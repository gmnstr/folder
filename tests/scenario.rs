//! The end-to-end library scenario: one consumer, real kernel transactions.
//!
//! Every other suite asks one question about one surface. This one asks the
//! question a library consumer actually asks — *can I take a long conversation,
//! find things in it, compress it non-destructively, read the original material
//! back, roll the summaries up, and survive a rewrite?* — and answers it by driving
//! the public surfaces in the order a consumer would.
//!
//! The chain, in order:
//!
//! 1. discovery: search the current projection, recheck a hit, read the structural
//!    status ([`folder_core::discovery`]);
//! 2. a non-prefix compression the *selector* chooses, committed through
//!    `Kernel::prepare` / `Kernel::accept` ([`folder_core::selection`]);
//! 3. retrieval of the material behind each block, while the blocks are still
//!    active — after a rollup the children are retired and can no longer be read
//!    ([`folder_core::retrieval`]);
//! 4. several independent blocks from separate commits, then a hierarchical
//!    rollup, then a rollup of the rollup;
//! 5. a `History::rewrite` followed by `Kernel::reconcile`, and what the library
//!    may still read afterwards — including the rewrite that cannot reprove the
//!    block, where the honest answer is invalidation and a kernel that refuses to
//!    render unaccounted material rather than dropping it silently.
//!
//! Nothing here is a new capability. The scenario uses the same surfaces a host
//! would: no `&mut Kernel` poking, no test-only hooks, and no production change
//! was needed to make it pass.

use folder_core::budget::{self, CharsPerToken};
use folder_core::discovery::{
    self, BlockCounts, Disclosure, Freshness, Query, Scope, StaleReason, Status,
};
use folder_core::history::{Authored, History};
use folder_core::journal::Host;
use folder_core::kernel::{
    AcceptOutcome, BlockStatus, Disposition, FoldRange, Op, ProjectionError, ProposalDef,
    Reconciliation, Retirement, View,
};
use folder_core::retrieval::{self, Depth};
use folder_core::selection::{rollup, select_with, RollupPolicy, SelectionPolicy};
use folder_core::tiers;
use folder_core::{BlockId, MsgId, ProposalId, ViewId};

/// The numbers this file states for the selection policy. The crate supplies no
/// default policy, so each test names its values here rather than relying on one.
fn stated_selection() -> SelectionPolicy {
    SelectionPolicy { keep_recent: 2, min_covered: 2, min_release: 0 }
}

// ---------------------------------------------------------------------------
// fixture
// ---------------------------------------------------------------------------

/// A twelve-message conversation. Each pair of lines names its own topic, so a
/// search can be aimed at a pair and a summary can be recognised by its text.
const MESSAGES: [&str; 12] = [
    "alpha incident log entry",
    "alpha incident follow up",
    "bravo sequencing plan",
    "bravo sequencing cost",
    "charlie rollout window",
    "charlie rollout risk",
    "delta vendor shortlist",
    "delta vendor quotes",
    "echo user feedback",
    "echo user survey",
    "foxtrot launch date",
    "foxtrot launch owner",
];

const ALPHA_SUMMARY: &str = "alpha incidents summarised";
const BRAVO_SUMMARY: &str = "bravo and charlie summarised";
const DELTA_SUMMARY: &str = "delta vendors summarised";
const FIRST_ROLLUP: &str = "alpha through charlie, rolled up";
const SECOND_ROLLUP: &str = "the first eight messages, rolled up";

fn hist() -> History {
    let mut h = History::new();
    for content in MESSAGES {
        h.append(content.to_string());
    }
    h
}

fn def(id: u64, base: ViewId, ops: Vec<Op>, dispositions: Vec<Disposition>) -> ProposalDef {
    ProposalDef { id: ProposalId(id), base_view: base, ops, dispositions }
}

/// The view slot that currently holds `id`. Slot indices and history indices are
/// the same only while nothing is compressed, so every plan here asks for the slot
/// by identity rather than assuming an offset.
fn slot_of(view: &View, id: MsgId) -> usize {
    (0..)
        .find(|index| view.msg_ref_at(*index).map(|r| r.id) == Some(id))
        .expect("the message is in this view")
}

/// A range fold over the inclusive span of messages `first..=last`.
fn range_op(view: &View, first: MsgId, last: MsgId, summary: &str) -> Op {
    Op::FoldRange {
        range: FoldRange {
            start: view.msg_ref_at(slot_of(view, first)).expect("start ref").into(),
            end: view.msg_ref_at(slot_of(view, last)).expect("end ref").into(),
        },
        children: vec![],
        summary: summary.to_string(),
        tier: tiers::SUMMARY,
    }
}

/// Commit one range fold over the inclusive span of messages `first..=last`.
fn commit_range(
    host: &mut Host,
    h: &History,
    proposal: u64,
    first: MsgId,
    last: MsgId,
    summary: &str,
) -> BlockId {
    let start = h.items().iter().position(|m| m.id == first).expect("first message");
    let end = h.items().iter().position(|m| m.id == last).expect("last message");
    let covered: Vec<MsgId> = h.items()[start..=end].iter().map(|m| m.id).collect();
    let v = host.kernel.issue_view(h).expect("view");
    let ops = vec![range_op(host.kernel.view(v).expect("view"), first, last, summary)];
    let dispositions: Vec<Disposition> = h
        .items()
        .iter()
        .map(|m| {
            if covered.contains(&m.id) {
                Disposition::cover(m.id, 0)
            } else {
                // Carry, not retain: a later commit must not withdraw the
                // coverage an earlier one took. `retain` here would silently hide
                // the first block (`NotDisclosed`), and the messages it stands for
                // would reappear as current text.
                Disposition::carry(m.id)
            }
        })
        .collect();
    let p = host.kernel.prepare(h, def(proposal, v, ops, dispositions)).expect("prepared");
    match host.kernel.accept(h, &p).expect("accepted") {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    }
}

fn status_of(host: &Host, block: BlockId) -> BlockStatus {
    host.kernel.state().blocks.get(&block).expect("block").status.clone()
}

fn cover_of(host: &Host, msg: MsgId) -> Option<BlockId> {
    host.kernel.state().accounting.get(&msg).and_then(|a| a.cover)
}

fn text_of(h: &History, msg: MsgId) -> String {
    h.items().iter().find(|m| m.id == msg).expect("message").content.clone()
}

// ---------------------------------------------------------------------------
// the scenario
// ---------------------------------------------------------------------------

#[test]
fn the_library_scenario_end_to_end() {
    let mut h = hist();
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");

    // -----------------------------------------------------------------------
    // 1. Discovery, before anything is compressed: the projection is twelve
    //    verbatim messages, and a search describes them as current text.
    // -----------------------------------------------------------------------
    let virgin = discovery::search(&host.kernel, &h, &Query::visible("incident")).expect("search");
    assert_eq!(virgin.found.len(), 2, "the two incident lines are shown verbatim");
    assert!(
        virgin.found.iter().all(|f| f.status == Status::Current && f.provenance.is_none()),
        "a message hit is current text with no block provenance"
    );
    assert!(
        virgin.found.iter().all(|f| f.address.epoch == host.kernel.state().epoch),
        "a hit names the epoch it was taken under"
    );
    let witness = virgin.found[0].clone();

    // A hit is judged against the current pairing, not against the revisions it
    // happened to record: nothing has changed yet, so it is fresh.
    assert_eq!(
        discovery::recheck(&host.kernel, &h, &witness),
        Freshness::Fresh,
        "an unchanged projection keeps a hit fresh"
    );

    let shape = discovery::status(&host.kernel, &h).expect("status");
    assert_eq!(shape.projection_slots, 12, "no block stands in the projection yet");
    assert_eq!(shape.blocks, BlockCounts::default(), "and no block is accepted state");
    assert!(shape.tiers.is_empty(), "so there is no tier rung to report");

    // A `Retired` query is refused before any state is read; withdrawn material
    // cannot be reached by widening a query.
    assert_eq!(
        discovery::search(&host.kernel, &h, &Query::retired("incident")),
        Err(discovery::Error::Unsupported { scope: Scope::Retired }),
        "the deferred scope is refused, not answered"
    );

    // -----------------------------------------------------------------------
    // 2. The host summarises the oldest prefix directly, the way a session
    //    boundary would. This is the one span the *selector* will not offer,
    //    because a selector protects a recent tail and starts after it.
    // -----------------------------------------------------------------------
    let alpha = commit_range(&mut host, &h, 1, MsgId(1), MsgId(2), ALPHA_SUMMARY);
    assert_eq!(alpha, BlockId(1));
    assert_eq!(
        (cover_of(&host, MsgId(1)), cover_of(&host, MsgId(2))),
        (Some(alpha), Some(alpha)),
        "the fold took the first two messages' coverage"
    );

    // -----------------------------------------------------------------------
    // 3. Non-prefix compression chosen by the advisory selector, then committed
    //    through the kernel like any other proposal. The selector takes the
    //    longest span it can in the run the tail leaves standing — messages
    //    three to six, not the oldest prefix it has already been spared.
    // -----------------------------------------------------------------------
    let policy = SelectionPolicy { keep_recent: 6, ..stated_selection() };
    let rendered = host.kernel.issue_render_view(&h).expect("render view");
    let selection =
        select_with(&host.kernel, &h, &rendered, &policy, &CharsPerToken).expect("selection");
    let span = selection.span.as_ref().expect("a span between the block and the tail");
    let inner = vec![MsgId(3), MsgId(4), MsgId(5), MsgId(6)];
    assert_eq!(span.covered, inner, "the selector compresses after the prefix, not it");
    assert_eq!(
        span.source_text,
        format!("{}\n{}\n{}\n{}", MESSAGES[2], MESSAGES[3], MESSAGES[4], MESSAGES[5]),
        "the span stands for exactly the four lines it covers"
    );
    assert_eq!(
        span.estimated_release,
        inner.iter().map(|id| budget::estimate_tokens(&text_of(&h, *id))).sum::<u64>(),
        "the release is the per-message sum, measured once, by the estimator it was given"
    );

    // A caller-supplied floor is a floor on the *gross* release, and it is the
    // caller's number: one token above what this span measures refuses it, while
    // exactly at it the span is proposed — the comparison is `<`, so the boundary
    // is kept rather than withheld. Refusal is silent and local: the answer is an
    // empty selection, not an error, and it proposes nothing.
    let floor = span.estimated_release;
    let too_high = SelectionPolicy { keep_recent: 6, min_release: floor + 1, ..stated_selection() };
    let withheld =
        select_with(&host.kernel, &h, &rendered, &too_high, &CharsPerToken).expect("selection");
    assert!(
        withheld.is_empty(),
        "a span that would release less than the caller asked for is simply not proposed"
    );
    let empty_base = host.kernel.issue_view(&h).expect("base view");
    assert!(
        withheld
            .proposal(&host.kernel, &h, ProposalId(9), empty_base, BRAVO_SUMMARY)
            .expect("proposal")
            .ops
            .is_empty(),
        "and an empty selection proposes no operations at all"
    );

    let at_the_floor = SelectionPolicy { keep_recent: 6, min_release: floor, ..stated_selection() };
    let at_the_floor =
        select_with(&host.kernel, &h, &rendered, &at_the_floor, &CharsPerToken).expect("selection");
    assert_eq!(
        at_the_floor.span.as_ref().map(|s| s.covered.clone()),
        Some(inner.clone()),
        "a span exactly at the floor is proposed: the floor is a floor, not a ceiling"
    );

    // The selector answers with a description; a view is a separate, deliberate
    // act. A render view is not a base view — the proposal needs the latter.
    let base = host.kernel.issue_view(&h).expect("base view");
    let proposal = selection
        .proposal(&host.kernel, &h, ProposalId(2), base, BRAVO_SUMMARY)
        .expect("proposal");
    let prepared = host.kernel.prepare(&h, proposal).expect("prepared");
    let AcceptOutcome::Committed { blocks, .. } = host.kernel.accept(&h, &prepared).expect("accepted")
    else {
        panic!("expected a commit");
    };
    assert_eq!(blocks, vec![BlockId(2)], "the selected span committed as one block");
    assert_eq!(
        [MsgId(3), MsgId(4), MsgId(5), MsgId(6)].map(|id| cover_of(&host, id)),
        [Some(BlockId(2)); 4],
        "and it took exactly the coverage the selector claimed"
    );

    // -----------------------------------------------------------------------
    // 4. Retrieval, while both blocks are still active. This is the step that
    //    must happen before a rollup: a rollup retires its children, and a
    //    retired block is provenance, not projection.
    // -----------------------------------------------------------------------
    let first_sources = format!("{}\n{}", MESSAGES[0], MESSAGES[1]);
    let alpha_one = retrieval::block(&host.kernel, &h, alpha, Depth::OneTierUp).expect("block one");
    assert_eq!(alpha_one.covers, vec![MsgId(1), MsgId(2)]);
    assert_eq!(alpha_one.tier, tiers::SUMMARY);
    assert_eq!(alpha_one.text(), first_sources, "a leaf block reads back its own lines");

    let bravo_one = retrieval::block(&host.kernel, &h, BlockId(2), Depth::OneTierUp).expect("block two");
    assert_eq!(
        bravo_one.text(),
        format!("{}\n{}\n{}\n{}", MESSAGES[2], MESSAGES[3], MESSAGES[4], MESSAGES[5]),
        "and so does the span the selector chose"
    );

    // The projection's first slot is the alpha block; `at_slot` resolves a slot
    // the projection actually prints and reads behind it.
    let shown = host.kernel.issue_render_view(&h).expect("render view");
    assert_eq!(
        retrieval::at_slot(&host.kernel, &h, &shown, 0, Depth::Full).expect("slot zero").text(),
        first_sources,
        "slot zero stands for the first two lines, read back verbatim"
    );
    assert_eq!(
        retrieval::at_slot(&host.kernel, &h, &shown, 1, Depth::Full).expect("slot one").text(),
        format!("{}\n{}\n{}\n{}", MESSAGES[2], MESSAGES[3], MESSAGES[4], MESSAGES[5]),
        "slot one is the block the selector committed, read back at full depth"
    );
    assert!(
        retrieval::at_slot(&host.kernel, &h, &shown, 2, Depth::Full).is_none(),
        "and a message slot is not a block slot"
    );

    // -----------------------------------------------------------------------
    // 5. A third, independent block from a separate commit — the consumer is
    //    compressing as the conversation grows, not rewriting one plan.
    // -----------------------------------------------------------------------
    let delta = commit_range(&mut host, &h, 3, MsgId(7), MsgId(8), DELTA_SUMMARY);
    assert_eq!(delta, BlockId(3));
    assert_eq!(
        (cover_of(&host, MsgId(7)), cover_of(&host, MsgId(8))),
        (Some(delta), Some(delta))
    );

    // -----------------------------------------------------------------------
    // 6. Discovery again, now that material is behind summaries. Searching the
    //    visible projection finds the summary, not the text it stands for; the
    //    source text is reachable only by naming the block.
    // -----------------------------------------------------------------------
    let behind = discovery::search(&host.kernel, &h, &Query::visible("incident")).expect("search");
    assert_eq!(
        behind.found.len(),
        1,
        "the incident lines are one summary now: {:?}",
        behind.found.iter().map(|f| (f.status, f.text.as_str())).collect::<Vec<_>>()
    );
    let summary_hit = &behind.found[0];
    assert_eq!(summary_hit.status, Status::Summarised);
    assert_eq!(summary_hit.text, ALPHA_SUMMARY, "a visible hit discloses the summary text");
    let provenance = summary_hit.provenance.as_ref().expect("a block hit carries provenance");
    assert_eq!(provenance.tier, tiers::SUMMARY);
    assert_eq!(provenance.covers, vec![MsgId(1), MsgId(2)]);
    assert!(provenance.children.is_empty(), "a leaf block consumed nothing");
    assert_eq!(
        provenance.depths,
        vec![Depth::OneTierUp, Depth::Full],
        "both retrieval depths remain available for a live block"
    );

    let inspected = discovery::inspect(&host.kernel, &h, alpha).expect("inspection");
    assert_eq!(inspected.disclosure, Disclosure::Shown, "the projection prints its summary");
    assert_eq!(inspected.tier, tiers::SUMMARY);
    assert_eq!(inspected.covers, vec![MsgId(1), MsgId(2)]);
    assert_eq!(inspected.hit.as_ref().map(|h| h.text.as_str()), Some(ALPHA_SUMMARY));

    let sources =
        discovery::search(&host.kernel, &h, &Query::behind_summary(alpha, "follow up")).expect("sources");
    assert_eq!(sources.found.len(), 1, "one block was named, so one disclosure");
    assert_eq!(sources.found[0].status, Status::Source, "naming a block asks for its material");
    assert_eq!(sources.found[0].scope, Scope::BehindSummary(alpha));
    assert_eq!(
        sources.found[0].text, first_sources,
        "the hit quotes the material one tier beneath the summary"
    );

    let shape = discovery::status(&host.kernel, &h).expect("status");
    assert_eq!(shape.blocks.shown, 3, "three accepted blocks, all printed");
    assert_eq!(shape.blocks.hidden, 0);
    assert_eq!((shape.blocks.retired_unfolded, shape.blocks.retired_consumed), (0, 0));
    assert_eq!(shape.tiers, vec![(tiers::SUMMARY, 3)], "three leaves on one rung");
    assert_eq!(shape.projection_slots, 7, "three summaries and four loose messages");

    // -----------------------------------------------------------------------
    // 7. The same summary-hit asked where the text went: the projection shows a
    //    summary, so the hit is intact but disclosed differently — not stale.
    // -----------------------------------------------------------------------
    // The message hit taken before compression is the interesting one: the bytes
    // are unchanged and the epoch is unchanged, but they are no longer shown
    // verbatim — the block stands for them, so the disclosure moved.
    assert_eq!(
        discovery::recheck(&host.kernel, &h, &witness),
        Freshness::DisclosedDifferently(Disclosure::Summarised(alpha)),
        "becoming a summary is a change of disclosure, not staleness"
    );
    // A hit on the block itself is fresh for as long as the projection prints it:
    // the summary it quoted is still the summary on screen.
    assert_eq!(
        discovery::recheck(&host.kernel, &h, summary_hit),
        Freshness::Fresh,
        "the block hit still describes the projection exactly",
    );

    // -----------------------------------------------------------------------
    // 8. A hierarchical rollup: two adjacent leaves become one block one rung
    //    deeper, and the children retire as consumed. Then the rollup of the
    //    rollup, which is how a long conversation ends up three rungs deep.
    // -----------------------------------------------------------------------
    let children = rollup(&host.kernel, &h, &RollupPolicy { max_children: 2 }).expect("a rollup");
    assert_eq!(children.children, vec![alpha, BlockId(2)], "the policy pairs adjacent leaves");
    assert_eq!(children.tier, tiers::ROLLUP, "a parent stands one rung above its children");

    let base = host.kernel.issue_view(&h).expect("base view");
    let proposal = children
        .proposal(&host.kernel, &h, ProposalId(4), base, FIRST_ROLLUP)
        .expect("proposal");
    let prepared = host.kernel.prepare(&h, proposal).expect("prepared");
    let AcceptOutcome::Committed { blocks, .. } = host.kernel.accept(&h, &prepared).expect("accepted")
    else {
        panic!("expected a commit");
    };
    assert_eq!(blocks, vec![BlockId(4)]);
    assert_eq!(
        status_of(&host, alpha),
        BlockStatus::Retired(Retirement::Consumed(BlockId(4))),
        "a consumed child is retired, by the block that consumed it"
    );

    let deeper = rollup(&host.kernel, &h, &RollupPolicy { max_children: 2 }).expect("a deeper rollup");
    assert_eq!(deeper.children, vec![BlockId(4), delta]);
    assert_eq!(deeper.tier, tiers::ARCHIVE, "and the rollup of a rollup is one rung deeper again");
    let base = host.kernel.issue_view(&h).expect("base view");
    let proposal = deeper
        .proposal(&host.kernel, &h, ProposalId(5), base, SECOND_ROLLUP)
        .expect("proposal");
    let prepared = host.kernel.prepare(&h, proposal).expect("prepared");
    let AcceptOutcome::Committed { blocks, .. } = host.kernel.accept(&h, &prepared).expect("accepted")
    else {
        panic!("expected a commit");
    };
    assert_eq!(blocks, vec![BlockId(5)]);

    let shape = discovery::status(&host.kernel, &h).expect("status");
    assert_eq!(shape.blocks.shown, 1, "one block stands for the first eight messages");
    assert_eq!(shape.tiers, vec![(tiers::ARCHIVE, 1)]);
    assert_eq!(shape.blocks.retired_consumed, 4, "everything below was consumed and retired");
    assert_eq!(shape.projection_slots, 5, "one summary and the four loose messages");

    // -----------------------------------------------------------------------
    // 9. Retrieval after the rollup. The top block can still produce every line
    //    it stands for, one tier up it produces its children's summaries, and
    //    the retired children can no longer be read at all.
    // -----------------------------------------------------------------------
    let top = retrieval::block(&host.kernel, &h, BlockId(5), Depth::Full).expect("the top block");
    assert_eq!(top.covers.len(), 8, "eight messages are still accounted for beneath it");
    assert_eq!(
        top.lines,
        MESSAGES[0..8].iter().map(|m| m.to_string()).collect::<Vec<_>>(),
        "and `Full` returns them in the history's order"
    );
    let one_up = retrieval::block(&host.kernel, &h, BlockId(5), Depth::OneTierUp).expect("one tier up");
    assert_eq!(one_up.lines.len(), 2, "one line per child summary, and no direct sources");
    assert!(
        one_up.lines[0].contains(FIRST_ROLLUP) && one_up.lines[1].contains(DELTA_SUMMARY),
        "the shallow read shows the summaries it directly consumed"
    );
    assert!(
        retrieval::block(&host.kernel, &h, alpha, Depth::Full).is_none(),
        "a retired child is provenance, not projection"
    );

    // -----------------------------------------------------------------------
    // 10. A rewrite the block survives: the tail after the block is dropped, the
    //     eight messages the block stands for are carried unchanged, and the
    //     kernel reconciles rather than failing. Everything the kernel had
    //     issued as a view is gone — views are bound to the epoch they were
    //     issued under, so a rewrite ends them.
    // -----------------------------------------------------------------------
    let witness_epoch = witness.address.epoch;
    let stale_view = host.kernel.issue_view(&h).expect("view");
    let authored: Vec<Authored> = h.items()[0..8].iter().map(Authored::carry).collect();
    h.rewrite(&authored).expect("rewrite");
    assert!(h.epoch() > witness_epoch, "a rewrite opens a new epoch");
    let keystone = host.kernel.reconcile(&h);
    let Reconciliation::Reconciled { kept, invalidated, .. } = keystone else {
        panic!("expected a reconciliation, got {keystone:?}");
    };
    assert_eq!(
        kept,
        vec![BlockId(1), BlockId(2), BlockId(3), BlockId(4), BlockId(5)],
        "every block still finds all of its sources in the rewritten prefix — retired children included, because a consumed block is still provenance"
    );
    assert!(invalidated.is_empty(), "so nothing is invalidated");
    assert!(
        host.kernel.view(stale_view).is_none(),
        "reconcile clears the views issued under the old epoch"
    );
    assert_eq!(
        discovery::recheck(&host.kernel, &h, &witness),
        Freshness::Stale(StaleReason::Rewrite {
            expected: witness_epoch,
            found: h.epoch()
        }),
        "a hit from before the rewrite no longer interprets: its epoch is gone"
    );

    let after = retrieval::block(&host.kernel, &h, BlockId(5), Depth::Full).expect("still readable");
    assert_eq!(after.lines.len(), 8, "a carried block still reads back every line it stands for");
    assert_eq!(
        discovery::search(&host.kernel, &h, &Query::visible("foxtrot")),
        Ok(discovery::Hits { found: vec![], truncated: false }),
        "the dropped tail is gone from the projection, not hidden behind a summary"
    );

    // -----------------------------------------------------------------------
    // 11. A rewrite the blocks cannot survive: only four of the eight messages
    //     remain, so the block that stood for all eight loses its proof — and a
    //     child is retired by its consumer, so the whole tree falls with it. The
    //     kernel then refuses to render messages whose coverage died with an
    //     invalidated block: an explicit refusal, not a silent omission.
    // -----------------------------------------------------------------------
    let authored: Vec<Authored> = h.items()[0..4].iter().map(Authored::carry).collect();
    h.rewrite(&authored).expect("rewrite");
    let keystone = host.kernel.reconcile(&h);
    let Reconciliation::Reconciled { kept, invalidated, .. } = keystone else {
        panic!("expected a reconciliation, got {keystone:?}");
    };
    assert!(
        kept.is_empty(),
        "nothing survives: a child is retired by its consumer, so dropping the top block drops the tree it stood on"
    );
    assert_eq!(
        invalidated,
        vec![BlockId(1), BlockId(2), BlockId(3), BlockId(4), BlockId(5)],
        "every block in the tree is invalidated, root first to leaf in the order the kernel names them"
    );
    assert!(host.kernel.block_ref(BlockId(5)).is_none(), "its reference dies with it");
    assert!(
        retrieval::block(&host.kernel, &h, BlockId(5), Depth::Full).is_none(),
        "and no material can be retrieved through it"
    );
    assert_eq!(cover_of(&host, MsgId(1)), None, "the coverage the survivors held is gone too");
    assert_eq!(
        discovery::status(&host.kernel, &h),
        Err(discovery::Error::Unrenderable(ProjectionError::Unaccounted(MsgId(1)))),
        "the kernel will not render a message whose coverage it could not carry; the host must re-project"
    );
}
