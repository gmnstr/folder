//! A transcript of the reversible compression lifecycle, driven the way a host
//! drives it: budget says when, policy says which span, the kernel decides whether
//! the proposal is legal.
//!
//! Nothing here is authoritative over the kernel; every step is a proposal the
//! kernel may refuse, and the transcript prints the projection after each accept so
//! the model-visible result is what is being demonstrated.
//!
//! Run with `cargo run --bin acp-lifecycle-demo`.

use folder_core::budget::{estimate_tokens, headroom, view_tokens, CharsPerToken};
use folder_core::history::History;
use folder_core::journal::Host;
use folder_core::kernel::{AcceptOutcome, Disposition, FoldRange, Op, ProposalDef, RenderSlot, RenderView};
use folder_core::policy::next_fold;
use folder_core::retrieval::{self, Depth};
use folder_core::tiers;
use folder_core::{BlockId, Incarnation, MsgId, ProposalId, StoreId};

/// A transcript line, so the demo reads as a sequence of state changes.
fn heading(step: &str) {
    println!("\n== {step} ==");
}

/// The projection the model would read, with slot labels.
fn show(label: &str, view: &RenderView) {
    println!("{label} ({} slots, ~{} tokens):", view.slots.len(), view_tokens(view, &CharsPerToken));
    for (i, slot) in view.slots.iter().enumerate() {
        let text = match slot {
            RenderSlot::Message { msg } => msg.content.clone(),
            RenderSlot::Summary { summary, .. } => format!("«{summary}»"),
        };
        println!("  {}: {text}", view.slot_label(i).unwrap_or_default());
    }
}

/// Prepare and accept one op through the durability gate. `covered` names the
/// messages the op accounts for; a fold that covers nothing creates a block the
/// kernel refuses to commit, so the caller must say what the summary stands for.
fn commit_with(host: &mut Host, proposal: u64, op: Op, covered: &[MsgId]) -> Option<AcceptOutcome> {
    let dispositions: Vec<Disposition> = host
        .history
        .items()
        .iter()
        .map(|m| if covered.contains(&m.id) { Disposition::cover(m.id, 0) } else { Disposition::carry(m.id) })
        .collect();
    let view = host.kernel.issue_view(&host.history).ok()?;
    let def = ProposalDef { id: ProposalId(proposal), base_view: view, ops: vec![op], dispositions };
    let prepared = host.kernel.prepare(&host.history, def).ok()?;
    host.accept(&prepared).ok().map(|(outcome, _)| outcome)
}

/// A lifecycle op keeps every message where it is, so nothing is covered anew.
fn commit(host: &mut Host, proposal: u64, op: Op) -> Option<AcceptOutcome> {
    commit_with(host, proposal, op, &[])
}

fn block_from(outcome: Option<AcceptOutcome>) -> Option<BlockId> {
    match outcome {
        Some(AcceptOutcome::Committed { blocks, .. }) => blocks.first().copied(),
        _ => None,
    }
}

fn main() {
    let mut history = History::new();
    for turn in 1..=6 {
        history.append(&format!("turn {turn}: the host appended a transcript line that the model has read"));
    }
    let mut host = Host::bootstrap_with(StoreId::new(1), history.clone(), Incarnation::new(1)).expect("host");
    let limit = 40;

    heading("the model's first projection");
    let view = host.kernel.issue_render_view(&history).expect("render");
    show("projection", &view);

    heading("budget says the projection no longer fits");
    println!("  ~{} tokens shown, {} left under the {limit}-token limit", view_tokens(&view, &CharsPerToken), headroom(&view, limit, &CharsPerToken));

    heading("policy proposes the oldest foldable span");
    let candidate = next_fold(&history, &view, 2).expect("a span to fold");
    let covered: Vec<MsgId> = candidate.covered.clone();
    let summary = format!("{} earlier turns", covered.len());
    let op = Op::FoldRange { range: FoldRange { start: candidate.start, end: candidate.end }, children: vec![], summary: summary.clone(), tier: tiers::SUMMARY };
    let dispositions: Vec<Disposition> = history
        .items()
        .iter()
        .map(|m| if covered.contains(&m.id) { Disposition::cover(m.id, 0) } else { Disposition::retain(m.id) })
        .collect();
    let view_id = host.kernel.issue_view(&history).expect("view");
    let def = ProposalDef { id: ProposalId(1), base_view: view_id, ops: vec![op], dispositions };
    let prepared = host.kernel.prepare(&history, def).expect("the kernel accepts the plan");
    let folded = block_from(host.accept(&prepared).map(|(outcome, _)| outcome).ok()).expect("a block");
    let view = host.kernel.issue_render_view(&history).expect("render");
    show("projection after the fold", &view);
    println!("  block {} covers ~{} tokens", folded.0, covered.iter().map(|m| estimate_tokens(&history.get(*m).unwrap().content)).sum::<u64>());

    heading("the model asks to see the block again (restore)");
    let r = host.kernel.block_ref(folded).expect("live");
    let restored = commit(&mut host, 2, Op::Restore { block: r });
    println!("  outcome: {restored:?}");
    println!("  the model still reads the summary; only refolding eligibility changed");

    heading("the host writes a tighter summary (refold)");
    let op = Op::Refold {
        block: host.kernel.block_ref(folded).expect("live"),
        summary: format!("{summary}, compacted at tier {}", tiers::deeper(tiers::SUMMARY)),
        tier: Some(tiers::deeper(tiers::SUMMARY)),
    };
    let refolded = commit(&mut host, 3, op);
    let view = host.kernel.issue_render_view(&history).expect("render");
    show("projection after the refold", &view);
    println!("  outcome: {refolded:?}");

    heading("reading the block back, one tier up");
    match retrieval::block(&host.kernel, &history, folded, Depth::OneTierUp) {
        Some(got) => println!("  {} lines, {} covered messages: {:?}", got.lines.len(), got.covers.len(), got.text()),
        None => println!("  not retrievable"),
    }

    heading("unfold: the host decides the summary is worse than the material");
    let r = host.kernel.block_ref(folded).expect("live");
    let unfolded = commit(&mut host, 4, Op::Unfold { block: r });
    let view = host.kernel.issue_render_view(&history).expect("render");
    show("projection after the unfold", &view);
    println!("  outcome: {unfolded:?}");

    heading("nested: fold, then roll two summaries into one");
    let view = host.kernel.issue_render_view(&history).expect("render");
    let candidate = next_fold(&history, &view, 3).expect("a span to fold");
    let covered = candidate.covered.clone();
    let inner = block_from(commit_with(
        &mut host,
        5,
        Op::FoldRange {
            range: FoldRange { start: candidate.start, end: candidate.end },
            children: vec![],
            summary: "the first three turns".to_string(),
            tier: tiers::SUMMARY,
        },
        &covered,
    ))
    .expect("inner block");
    let rollup = commit(
        &mut host,
        6,
        Op::Fold { sources: vec![], children: vec![inner], summary: "the first three turns, rolled up".to_string(), tier: tiers::for_children(&[tiers::SUMMARY]) },
    );
    let view = host.kernel.issue_render_view(&history).expect("render");
    show("projection after the rollup", &view);
    println!("  outcome: {rollup:?}");
    println!("  inner block status: {:?}", host.kernel.state().blocks[&inner].status);
}
