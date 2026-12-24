//! End-to-end demo: read a Codex rollout, fold one explicit range with a
//! caller-supplied summary, commit it, render the model-visible projection, and
//! append a continuation turn on top of the committed state.
//!
//! Every conclusion is printed as a machine-checkable `check <name>: OK` line or
//! `check <name>: FAIL <reason>`; any FAIL makes the process exit non-zero.

use std::collections::BTreeSet;
use std::process::ExitCode;

use folder_core::history::{History, Message};
use folder_core::kernel::{Disposition, FoldRange, Kernel, Op, ProposalDef, Rendered};
use folder_core::retrieval::{self, Depth};
use folder_core::rollout::{self, Built, Role};
use folder_core::{BlockId, GroupId, MsgId, ProposalId, ViewId};

struct Args {
    transcript: Option<String>,
    from: Option<u64>,
    to: Option<u64>,
    summary: Option<String>,
    append: Option<String>,
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("acp-fold-demo: {e}");
            eprintln!("usage: acp-fold-demo --transcript <rollout.jsonl> [--from N] [--to M] [--summary <file>] [--append <text>]");
            return ExitCode::from(2);
        }
    };
    let path = match &args.transcript {
        Some(p) => p,
        None => return ExitCode::from(2),
    };
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("acp-fold-demo: cannot read {path}: {e}");
            return ExitCode::from(2);
        }
    };
    match run(&args, &text) {
        Ok(failures) if failures == 0 => ExitCode::SUCCESS,
        Ok(failures) => {
            eprintln!("acp-fold-demo: {failures} check(s) failed");
            ExitCode::FAILURE
        }
        Err(e) => {
            println!("FAIL {e}");
            eprintln!("acp-fold-demo: {e}");
            ExitCode::FAILURE
        }
    }
}

fn parse_args() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let mut args = Args { transcript: None, from: None, to: None, summary: None, append: None };
    while let Some(flag) = it.next() {
        let raw = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
        args.set(&flag, raw)?;
    }
    if args.transcript.is_none() {
        return Err("--transcript is required".to_string());
    }
    Ok(args)
}

impl Args {
    /// One flag and its raw value. Split out of `parse_args` so the argument
    /// grammar stays readable and each rejection names its own flag.
    fn set(&mut self, flag: &str, raw: String) -> Result<(), String> {
        match flag {
            "--transcript" => self.transcript = Some(raw),
            "--from" => self.from = Some(parse_index(flag, &raw)?),
            "--to" => self.to = Some(parse_index(flag, &raw)?),
            "--summary" => self.summary = Some(read_text(&raw)?),
            "--append" => self.append = Some(raw),
            other => return Err(format!("unknown argument {other}")),
        }
        Ok(())
    }
}

fn parse_index(flag: &str, raw: &str) -> Result<u64, String> {
    raw.parse::<u64>().map_err(|e| format!("{flag}: {e}"))
}

fn read_text(path: &str) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("--summary {path}: {e}"))
}

fn run(args: &Args, text: &str) -> Result<usize, String> {
    let parsed = rollout::parse_rollout(text);
    let built = rollout::build(&parsed.items);
    let history = built.history.clone();
    println!("items parsed: {} skipped: {} messages: {}", parsed.items.len(), parsed.skipped, history.len());
    if !built.ungrouped.is_empty() {
        println!("ungrouped calls: {}", built.ungrouped.join(","));
    }
    let (from, to) = match (args.from, args.to) {
        (Some(f), Some(t)) => (f, t),
        (Some(_), None) | (None, Some(_)) => {
            // Half a range is not a smaller request, it is an under-specified one:
            // falling back to the default range would fold a span the caller never
            // named while reporting the range it did name.
            return Err("--from and --to name one range and must be given together".to_string());
        }
        (None, None) => {
            let (start, end) = default_range(&built).map_err(|why| format!("no range selected: {why}"))?;
            (start + 1, end + 1)
        }
    };
    let from_idx = from.checked_sub(1).ok_or("--from must be 1 or greater")? as usize;
    let to_idx = to.checked_sub(1).ok_or("--to must be 1 or greater")? as usize;
    if from > to || to_idx >= history.len() {
        return Err(format!("range {from}..{to} is not inside the transcript ({} messages)", history.len()));
    }
    let summary = match &args.summary {
        Some(s) => s.trim().to_string(),
        None => format!("[summary] {} messages ({}..{}) of tool work, summarised by the caller", to - from + 1, from, to),
    };
    println!("range: {}..{} messages={}", from, to, to - from + 1);
    println!("volume before: messages={} chars={}", history.len(), chars(&history));
    let folded = fold_layout(&built, from_idx, to_idx);
    run_fold(&built, &summary, from_idx, to_idx, args.append.as_deref(), &folded)
}

fn run_fold(
    built: &Built,
    summary: &str,
    from_idx: usize,
    to_idx: usize,
    append: Option<&str>,
    folded: &FoldCheck,
) -> Result<usize, String> {
    let mut history = built.history.clone();
    let mut kernel = Kernel::new(&history);
    let view = kernel.issue_view(&history).map_err(|e| format!("issue_view: {e:?}"))?;
    let start = kernel.view(view).and_then(|v| v.msg_ref_at(from_idx)).ok_or("start reference missing")?;
    let end = kernel.view(view).and_then(|v| v.msg_ref_at(to_idx)).ok_or("end reference missing")?;
    let dispositions = layout_dispositions(&history, from_idx, to_idx);
    let def = ProposalDef {
        id: ProposalId(1),
        base_view: view,
        ops: vec![Op::FoldRange { range: FoldRange { start: start.into(), end: end.into() }, children: Vec::new(), summary: summary.to_string(), tier: 0 }],
        dispositions,
    };
    let prepared = kernel.prepare(&history, def).map_err(|e| format!("prepare: {e:?}"))?;
    let outcome = kernel.accept(&history, &prepared).map_err(|e| format!("accept: {e:?}"))?;
    let block = match outcome {
        folder_core::kernel::AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => return Err(format!("accept did not commit: {other:?}")),
    };
    println!("block: {}", block.0);
    let rendered = kernel.render(&history).map_err(|e| format!("render: {e:?}"))?;
    print_render("projection", &rendered);
    let after_chars = render_chars(&rendered);
    println!("volume after: messages={} chars={}", rendered.len(), after_chars);

    let mut failures = 0;
    failures += check("surviving_refs", surviving_refs(&kernel, &history, view));
    failures += check("accounting_complete", accounting_complete(&kernel, &history));
    failures += check("no_content_lost", no_content_lost(&kernel, &history, &rendered, block, folded));
    failures += check("compression", compression(chars(&history), after_chars));

    if let Some(turn) = append {
        failures += continuation(&mut history, &kernel, view, block, turn, folded);
    }
    Ok(failures)
}

/// The continuation check: append the next user turn on top of the committed
/// state and re-render. The surviving tail must be untouched and nothing that was
/// folded may come back as text or disappear.
fn continuation(
    history: &mut History,
    kernel: &Kernel,
    view: ViewId,
    block: BlockId,
    turn: &str,
    folded: &FoldCheck,
) -> usize {
    history.append(turn);
    println!("appended: chars={}", turn.chars().count());
    let after = match kernel.render(history) {
        Ok(after) => after,
        Err(e) => {
            println!("check continuation_render: FAIL render after append: {e:?}");
            return 1;
        }
    };
    print_render("projection_after_append", &after);
    println!("volume after append: messages={} chars={}", after.len(), render_chars(&after));
    let mut failures = 0;
    failures += check("continuation_refs", surviving_refs(kernel, history, view));
    failures += check("continuation_tail", continuation_tail(&after, turn));
    failures += check("continuation_no_loss", no_content_lost(kernel, history, &after, block, folded));
    failures
}

/// Which messages the fold is supposed to replace, captured before the commit so
/// the checks compare against the caller's intent rather than against the result.
struct FoldCheck {
    folded: BTreeSet<MsgId>,
    content: Vec<(MsgId, String)>,
}

fn fold_layout(built: &Built, from: usize, to: usize) -> FoldCheck {
    let items = built.history.items();
    let mut folded = BTreeSet::new();
    let mut content = Vec::new();
    for (i, m) in items.iter().enumerate() {
        if i >= from && i <= to {
            folded.insert(m.id);
            content.push((m.id, m.content.clone()));
        }
    }
    FoldCheck { folded, content }
}

/// The candidate projection: the selected span is covered by one block, so exactly
/// one summary represents it. Nothing is omitted, so every other message is
/// retained. This is the caller's whole statement; the kernel re-derives it.
fn layout_dispositions(history: &History, from: usize, to: usize) -> Vec<Disposition> {
    let mut out = Vec::new();
    for (i, m) in history.items().iter().enumerate() {
        if i >= from && i <= to {
            out.push(Disposition::cover(m.id, 0));
        } else {
            out.push(Disposition::retain(m.id));
        }
    }
    out
}

fn chars(history: &History) -> usize {
    history.items().iter().map(|m| m.content.chars().count()).sum()
}

fn render_chars(rendered: &[Rendered]) -> usize {
    rendered
        .iter()
        .map(|r| match r {
            Rendered::Message { content, .. } => content.chars().count(),
            Rendered::Summary { summary, .. } => summary.chars().count(),
        })
        .sum()
}

fn print_render(label: &str, rendered: &[Rendered]) {
    println!("{label}: items={}", rendered.len());
    for item in rendered {
        match item {
            Rendered::Message { msg, seq, content } => {
                println!("  msg id={} seq={} chars={}", msg.0, seq.0, content.chars().count())
            }
            Rendered::Summary { block, summary, covers, first_seq, .. } => {
                let shown: Vec<String> = covers.iter().take(6).map(|c| c.0.to_string()).collect();
                let more = if covers.len() > shown.len() { ",..." } else { "" };
                println!(
                    "  summary block={} first_seq={} covers={} covers_n={} chars={}",
                    block.0,
                    first_seq.0,
                    format!("[{}{}]", shown.join(","), more),
                    covers.len(),
                    summary.chars().count()
                )
            }
        }
    }
}

/// A fold must make the model-visible view smaller. A "summary" longer than what it
/// replaces is not compression, so the demo fails instead of printing a reassuring
/// volume line.
fn compression(before: usize, after: usize) -> Result<(), String> {
    if after >= before {
        return Err(format!("the projection did not shrink: {before} chars before, {after} after"));
    }
    Ok(())
}

fn check(name: &str, result: Result<(), String>) -> usize {
    match result {
        Ok(()) => {
            println!("check {name}: OK");
            0
        }
        Err(why) => {
            println!("check {name}: FAIL {why}");
            1
        }
    }
}

/// Every reference the pre-fold view handed out must still validate: a fold
/// changes what the model sees, never what a reference means.
fn surviving_refs(kernel: &Kernel, history: &History, view: folder_core::ViewId) -> Result<(), String> {
    let v = kernel.view(view).ok_or("view vanished")?;
    for item in &v.items {
        let r = v.msg_ref(item.id).ok_or_else(|| format!("no ref for {}", item.id.0))?;
        kernel.validate_ref(history, &r).map_err(|e| format!("ref {} does not validate: {e:?}", item.id.0))?;
    }
    Ok(())
}

/// Every bound message is retained, covered or omitted with a reason.
fn accounting_complete(kernel: &Kernel, history: &History) -> Result<(), String> {
    let projection = kernel.projection().map_err(|e| format!("projection: {e:?}"))?.ok_or("no projection")?;
    for entry in projection {
        let a = entry.accounted;
        if !a.retain && a.cover.is_none() && a.omit.is_none() {
            return Err(format!("message {} has no disposition", entry.msg.0));
        }
    }
    for m in history.items() {
        if kernel.state().accounting.get(&m.id).is_none() {
            return Err(format!("bound message {} is unaccounted", m.id.0));
        }
    }
    Ok(())
}

/// Nothing disappeared except the span the caller folded: every other message is
/// still in the projection, verbatim, and every folded original is still readable
/// through the committed block.
///
/// The second half compares the retrieved originals, not the summary's claim:
/// `covers` is the block's own assertion about what it stands for, so accepting
/// membership in it would pass for an archive whose sources no longer hold the
/// text. What this proves is that the folded text is retrievable verbatim from
/// the committed block after the fold; it says nothing about whether the journal
/// holding that block survives a crash, which is the store's own guarantee.
fn no_content_lost(
    kernel: &Kernel,
    history: &History,
    rendered: &[Rendered],
    block: BlockId,
    folded: &FoldCheck,
) -> Result<(), String> {
    let covered = summarised(rendered);
    for m in history.items() {
        if folded.folded.contains(&m.id) {
            continue;
        }
        if !shown_verbatim(rendered, m) && !covered.contains(&m.id) {
            return Err(format!("message {} vanished from the projection", m.id.0));
        }
    }
    let archived = retrieval::block(kernel, history, block, Depth::Full)
        .ok_or_else(|| format!("block {} is not retrievable", block.0))?;
    for (id, content) in &folded.content {
        if !covered.contains(id) {
            return Err(format!("folded message {} is not represented by any summary", id.0));
        }
        if content.is_empty() {
            // An original with no text has nothing to lose; the check is about the
            // bytes the caller asked to fold away.
            continue;
        }
        if !archived.lines.iter().any(|line| line == content) {
            return Err(format!("folded message {} is not archived verbatim", id.0));
        }
    }
    Ok(())
}

/// Every message any rendered summary claims to stand for.
fn summarised(rendered: &[Rendered]) -> BTreeSet<MsgId> {
    let mut covered = BTreeSet::new();
    for item in rendered {
        if let Rendered::Summary { covers, .. } = item {
            covered.extend(covers.iter().copied());
        }
    }
    covered
}

/// Whether this message survives as its own text, byte for byte.
fn shown_verbatim(rendered: &[Rendered], m: &Message) -> bool {
    rendered
        .iter()
        .any(|r| matches!(r, Rendered::Message { msg, content, .. } if *msg == m.id && *content == m.content))
}

fn continuation_tail(rendered: &[Rendered], turn: &str) -> Result<(), String> {
    match rendered.last() {
        Some(Rendered::Message { content, .. }) if content == turn => Ok(()),
        other => Err(format!("the appended turn is not the last rendered item: {other:?}")),
    }
}

/// The default range: the longest contiguous run of complete tool groups that
/// sits before the final user turn. Returns 0-based indices. When there is no such
/// run this says so instead of folding something else.
fn default_range(built: &Built) -> Result<(u64, u64), String> {
    let items = built.history.items();
    let last_user = match items.iter().enumerate().filter(|(i, _)| built.roles[*i] == Role::User).map(|(i, _)| i).last() {
        Some(i) => i,
        None => return Err("the transcript has no user turn".to_string()),
    };
    let ok = |i: usize| match items[i].group {
        Some(g) => group_complete(built, g) && group_ends_before(built, g, last_user),
        None => false,
    };
    let mut best: Option<(usize, usize)> = None;
    let mut run: Option<(usize, usize)> = None;
    for i in 0..last_user {
        if ok(i) {
            run = Some((run.map(|(s, _)| s).unwrap_or(i), i));
        } else if let Some(span) = run.take() {
            best = longest(best, span);
        }
    }
    if let Some(span) = run {
        best = longest(best, span);
    }
    best.map(|(s, e)| (s as u64, e as u64)).ok_or_else(|| {
        format!("no complete tool group before the final user turn (which is at {:?})", items[last_user].seq)
    })
}

fn longest(best: Option<(usize, usize)>, candidate: (usize, usize)) -> Option<(usize, usize)> {
    match best {
        Some((s, e)) if e - s >= candidate.1 - candidate.0 => Some((s, e)),
        _ => Some(candidate),
    }
}

fn group_complete(built: &Built, g: GroupId) -> bool {
    let mut call = false;
    let mut output = false;
    for (i, m) in built.history.items().iter().enumerate() {
        if m.group == Some(g) {
            match built.roles[i] {
                Role::ToolCall => call = true,
                Role::ToolOutput => output = true,
                _ => {}
            }
        }
    }
    call && output
}

fn group_ends_before(built: &Built, g: GroupId, limit: usize) -> bool {
    built.history.items().iter().enumerate().all(|(i, m)| m.group != Some(g) || i < limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    // A rollout with one complete tool exchange and a closing user turn, so the
    // default-range path has something to select: that is the path a half-specified
    // range used to fall into.
    fn transcript() -> &'static str {
        concat!(
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"hello"}]}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"custom_tool_call","call_id":"c1","name":"apply_patch","input":{"patch":"p"}}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"c1","output":"a long tool output that gives the fold something to compress away, repeated so the projection shrinks by more than the summary costs"}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"next"}]}}"#,
            "\n",
        )
    }

    fn args(from: Option<u64>, to: Option<u64>) -> Args {
        Args { transcript: Some("inline".to_string()), from, to, summary: None, append: None }
    }

    #[test]
    fn a_half_specified_range_is_refused() {
        // Discriminates: `--from` alone used to fall into the default-range arm and
        // fold a span the caller never named.
        for (from, to) in [(Some(1), None), (None, Some(3))] {
            let refused = run(&args(from, to), transcript()).expect_err("half a range is not a range");
            assert!(refused.contains("together"), "unexpected refusal: {refused}");
        }
    }

    /// A kernel with indices 1..=2 folded, plus the check the demo runs against it.
    fn folded() -> (Kernel, History, BlockId, FoldCheck) {
        let parsed = rollout::parse_rollout(transcript());
        let built = rollout::build(&parsed.items);
        let history = built.history.clone();
        let mut kernel = Kernel::new(&history);
        let view = kernel.issue_view(&history).expect("view");
        let start = kernel.view(view).and_then(|v| v.msg_ref_at(1)).expect("start");
        let end = kernel.view(view).and_then(|v| v.msg_ref_at(2)).expect("end");
        let def = ProposalDef {
            id: ProposalId(1),
            base_view: view,
            ops: vec![Op::FoldRange {
                range: FoldRange { start: start.into(), end: end.into() },
                children: Vec::new(),
                summary: "the tool exchange".to_string(),
                tier: 0,
            }],
            dispositions: layout_dispositions(&history, 1, 2),
        };
        let prepared = kernel.prepare(&history, def).expect("prepare");
        let outcome = kernel.accept(&history, &prepared).expect("accept");
        let block = match outcome {
            folder_core::kernel::AcceptOutcome::Committed { blocks, .. } => blocks[0],
            other => panic!("accept did not commit: {other:?}"),
        };
        (kernel, history, block, fold_layout(&built, 1, 2))
    }

    #[test]
    fn a_folded_original_that_is_not_archived_is_refused() {
        // Discriminates: membership in `covers` is the block's own claim, so a check
        // that trusts it passes even when the archived sources no longer hold the
        // text. Comparing the retrieved originals is what makes the claim testable.
        let (kernel, history, block, folded) = folded();
        let rendered = kernel.render(&history).expect("render");
        let mut tampered = FoldCheck { folded: folded.folded.clone(), content: folded.content.clone() };
        assert!(!tampered.content.is_empty(), "the fold covers the tool exchange");
        tampered.content[0].1 = "text that is nowhere in the archive".to_string();
        let refused = no_content_lost(&kernel, &history, &rendered, block, &tampered)
            .expect_err("an original the block does not hold must not pass");
        assert!(refused.contains("not archived verbatim"), "unexpected refusal: {refused}");
    }

    #[test]
    fn an_empty_original_is_not_a_loss() {
        // Discriminates: an original with no text has nothing to lose; failing it
        // turned a legitimate fold into a demo failure.
        let (kernel, history, block, folded) = folded();
        let rendered = kernel.render(&history).expect("render");
        let mut empty = FoldCheck { folded: folded.folded.clone(), content: folded.content.clone() };
        empty.content[0].1 = String::new();
        assert!(no_content_lost(&kernel, &history, &rendered, block, &empty).is_ok());
    }
}
