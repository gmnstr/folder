//! Economic range planning: which stretch of history is worth folding, by token mass.
//!
//! Advisory only. The planner reads a kernel, a history and one rendered view, and
//! returns either a [`Selection`] that the existing proposal path turns into a plan,
//! or the reason no fold is due. It mutates nothing and reads no clock, so the same
//! inputs always give the same answer. The kernel still validates every plan it is
//! given: nothing here can commit.
//!
//! Rules, in order:
//!
//! * A message is eligible only when the view shows it verbatim, no accepted cover or
//!   omission names it, no active block extent contains it, the kernel does not hold
//!   it under an exclusion, and it is not in the protected tail.
//! * Eligible messages form runs of adjacent history positions. An ineligible message
//!   ends a run, so a plan never crosses a hidden, covered or pinned message.
//! * A group is indivisible. A group whose members are not all eligible, or do not all
//!   sit in one run, is removed from eligibility as a whole. A group that touches the
//!   tail is therefore kept whole.
//! * The tail is the newest rendered messages whose mass first reaches
//!   `fold_keep_tail_tokens`, that message included. With `tail_down` on, the tail
//!   instead rounds *down* to whole steps: the newest step is always kept, and older
//!   whole steps only while the kept mass stays within `fold_keep_tail_tokens`.
//! * The planner returns the oldest run whose mass reaches `fold_range_tokens` and
//!   covers at least `min_messages` messages, cut at the first group-safe position
//!   where both hold. A run that never reaches both is passed over for the next one.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::budget::Estimator;
use crate::history::History;
use crate::kernel::{Kernel, MsgRef, RangePoint, RenderSlot, RenderView};
use crate::selection::{SelectedSpan, Selection, SelectionError, SourceMessage};
use crate::tiers;
use crate::{GroupId, MsgId};

/// Both figures are required and there is no default: a host must choose its own
/// economics, and a silent zero would switch folding off or on without anyone saying so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EconomicPolicy {
    /// Minimum eligible mass before a fold is due, and the size a planned range aims
    /// for. Compared with `>=`: a run at exactly this mass is due.
    pub fold_range_tokens: u64,
    /// Newest token mass that is never folded.
    pub fold_keep_tail_tokens: u64,
    /// Keep the tail rounded down to whole steps instead of up to the message that
    /// first reaches `fold_keep_tail_tokens`. The newest step is always kept, however
    /// large; older whole steps are kept only while the kept mass stays within
    /// `fold_keep_tail_tokens`. `fold_keep_tail_tokens == 0` keeps nothing either way.
    pub tail_down: bool,
    /// Fewest messages a planned range covers. A run that reaches the mass with fewer
    /// messages is extended to the next group-safe cut that covers enough, or passed
    /// over. Compared with `>=`.
    pub min_messages: usize,
}

/// Why no fold is due.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotDue {
    /// Eligible mass exists but no single run reaches the threshold by mass. `found` is the
    /// largest run's mass, because a fold cannot span two runs; `needed` is the threshold.
    BelowThreshold { found: u64, needed: u64 },
    /// A run reaches the threshold by mass, but no range over it holds `min_messages`
    /// messages. `found` is the message count of the largest such run, `needed` is
    /// `min_messages`. Mass is not the reason here, so `BelowThreshold` is not returned.
    TooFewMessages { found: usize, needed: usize },
    /// No message is eligible at all.
    NothingEligible,
}

/// The planner's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EconomicPlan {
    /// A span to hand to `Selection::proposal`. Its `span` is always `Some`.
    Due(Box<Selection>),
    NotDue(NotDue),
}

/// Plan the oldest group-safe fold whose eligible mass reaches `policy.fold_range_tokens`.
///
/// `walls` names messages the host cannot let a fold cover, for example a row it cannot
/// address or a tool call still running. A wall is never eligible, so a run stops in front of
/// it and the next one starts behind it, and a group with a wall in it is kept whole. Pass an
/// empty set when there are none. Without it a host that has to refuse the oldest run would
/// be given the same run again on every call.
///
/// `view` must describe the same epoch and revision as `history`; anything else is
/// refused with the same errors [`crate::selection::select`] gives. Masses are
/// measured with `estimator` and summed with saturation, so an overflowing sum
/// saturates rather than wrapping.
pub fn plan_economic(
    kernel: &Kernel,
    history: &History,
    view: &RenderView,
    policy: &EconomicPolicy,
    walls: &HashSet<MsgId>,
    estimator: &dyn Estimator,
) -> Result<EconomicPlan, SelectionError> {
    if view.epoch != history.epoch() {
        return Err(SelectionError::StaleView { view: view.epoch, history: history.epoch() });
    }
    if view.history_rev != history.rev() {
        return Err(SelectionError::StaleRevision { view: view.history_rev, history: history.rev() });
    }

    let items = history.items();
    let n = items.len();
    let state = kernel.state();
    let index: HashMap<MsgId, usize> = items.iter().enumerate().map(|(at, m)| (m.id, at)).collect();
    let tokens: Vec<u64> = items.iter().map(|m| estimator.tokens(&m.content)).collect();

    // The verbatim form of each message the view shows, by history position.
    let mut refs: Vec<Option<&MsgRef>> = vec![None; n];
    for slot in &view.slots {
        if let RenderSlot::Message { msg } = slot {
            if let Some(&at) = index.get(&msg.id) {
                refs[at] = Some(msg);
            }
        }
    }

    let tail = if policy.tail_down {
        tail_start_down(view, &index, items, &tokens, policy.fold_keep_tail_tokens, n)
    } else {
        tail_start(view, &index, &tokens, policy.fold_keep_tail_tokens, n)
    };

    // Extents of live blocks. A message inside one stands under that block even when no
    // disposition names it, as a restored block does.
    let extents: Vec<(u64, u64)> = state
        .blocks
        .iter()
        .filter(|(_, block)| block.is_active())
        .filter_map(|(id, _)| kernel.block_span(*id))
        .map(|(lo, hi)| (lo.0, hi.0))
        .collect();

    let mut eligible = vec![false; n];
    for (at, m) in items.iter().enumerate() {
        let accounted_ok = match state.accounting.get(&m.id) {
            Some(a) => a.cover.is_none() && a.omit.is_none(),
            None => true,
        };
        eligible[at] = refs[at].is_some()
            && at < tail
            && accounted_ok
            && !walls.contains(&m.id)
            && !state.excluded.contains(&m.id)
            && !extents.iter().any(|&(lo, hi)| m.seq.0 >= lo && m.seq.0 <= hi);
    }

    // Members of each group, ascending by position, so `last()` is the group's extent.
    let mut groups: BTreeMap<GroupId, Vec<usize>> = BTreeMap::new();
    for (at, m) in items.iter().enumerate() {
        if let Some(group) = m.group {
            groups.entry(group).or_default().push(at);
        }
    }
    loop {
        let run_of = run_ids(&eligible);
        let mut changed = false;
        for members in groups.values() {
            let first = run_of[members[0]];
            let whole = first.is_some() && members.iter().all(|&at| run_of[at] == first);
            if whole {
                continue;
            }
            for &at in members {
                if eligible[at] {
                    eligible[at] = false;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    if !eligible.iter().any(|&e| e) {
        return Ok(EconomicPlan::NotDue(NotDue::NothingEligible));
    }

    // reach[at]: the furthest position a cut must include once it includes `at`.
    let mut reach: Vec<usize> = (0..n).collect();
    for members in groups.values() {
        if let Some(&last) = members.last() {
            for &at in members {
                reach[at] = last;
            }
        }
    }

    let threshold = policy.fold_range_tokens;
    let mut best = 0u64;
    // The largest run that reached the threshold by mass and had too few messages for any
    // range over it, counted in messages.
    let mut too_few: Option<usize> = None;
    let runs = adjacent_runs(&eligible);
    for &(start, end) in &runs {
        let mass = tokens[start..=end].iter().fold(0u64, |sum, &t| sum.saturating_add(t));
        best = best.max(mass);
        if mass < threshold {
            continue;
        }
        let mut acc = 0u64;
        let mut reach_max = start;
        for (offset, (&tok, &reach_at)) in tokens[start..=end].iter().zip(&reach[start..=end]).enumerate() {
            let at = start + offset;
            acc = acc.saturating_add(tok);
            reach_max = reach_max.max(reach_at);
            let covered = at - start + 1;
            if acc >= threshold && covered >= policy.min_messages && reach_max <= at {
                let span_mass = tokens[start..=at].iter().fold(0u64, |sum, &t| sum.saturating_add(t));
                if let Some(span) = selection(kernel, view, items, &refs, start, at, span_mass) {
                    return Ok(EconomicPlan::Due(Box::new(span)));
                }
            }
        }
        // A run of fewer messages than the minimum can never cover enough of them, so its
        // failure is the count, whatever its mass.
        let messages = end - start + 1;
        if messages < policy.min_messages {
            too_few = Some(too_few.map_or(messages, |seen| seen.max(messages)));
        }
    }

    if let Some(found) = too_few {
        return Ok(EconomicPlan::NotDue(NotDue::TooFewMessages { found, needed: policy.min_messages }));
    }
    Ok(EconomicPlan::NotDue(NotDue::BelowThreshold { found: best, needed: threshold }))
}

/// History position of the first tail message. Positions at or after it are kept.
///
/// `keep == 0` keeps nothing, so the tail starts past the end. If the newest rendered
/// messages never reach `keep`, the whole rendered projection is kept.
fn tail_start(view: &RenderView, index: &HashMap<MsgId, usize>, tokens: &[u64], keep: u64, n: usize) -> usize {
    if keep == 0 {
        return n;
    }
    let mut mass = 0u64;
    for slot in view.slots.iter().rev() {
        let RenderSlot::Message { msg } = slot else { continue };
        let Some(&at) = index.get(&msg.id) else { continue };
        mass = mass.saturating_add(tokens[at]);
        if mass >= keep {
            return at;
        }
    }
    0
}

/// History position of the first tail message when `tail_down` is on. Positions at or
/// after it are kept.
///
/// Steps are whole. The newest step is always kept, because the model has not answered
/// it yet, however large it is. Older steps are kept whole only while the kept mass
/// stays within `keep`, so the kept tail rounds `keep` down to a step boundary rather
/// than up to a message boundary. A step is a maximal run of consecutive shown
/// messages sharing a group, or one ungrouped message.
///
/// `keep == 0` keeps nothing, exactly as in [`tail_start`]: the switch changes how a
/// positive keep rounds, never what zero means.
fn tail_start_down(view: &RenderView, index: &HashMap<MsgId, usize>, items: &[crate::history::Message], tokens: &[u64], keep: u64, n: usize) -> usize {
    if keep == 0 {
        return n;
    }
    let mut shown: Vec<usize> = view
        .slots
        .iter()
        .filter_map(|slot| match slot {
            RenderSlot::Message { msg } => index.get(&msg.id).copied(),
            _ => None,
        })
        .collect();
    shown.sort_unstable();
    let mut start = n;
    let mut mass = 0u64;
    let mut end = shown.len();
    let mut first = true;
    while end > 0 {
        let mut from = end - 1;
        if let Some(group) = items[shown[from]].group {
            while from > 0 && items[shown[from - 1]].group == Some(group) {
                from -= 1;
            }
        }
        let step = shown[from..end].iter().fold(0u64, |sum, &at| sum.saturating_add(tokens[at]));
        if !first && mass.saturating_add(step) > keep {
            return start;
        }
        mass = mass.saturating_add(step);
        start = shown[from];
        end = from;
        first = false;
    }
    start
}

/// Run id per position: `None` for an ineligible position, and a fresh id after every
/// ineligible position, so two positions share an id only when nothing separates them.
fn run_ids(eligible: &[bool]) -> Vec<Option<usize>> {
    let mut out = Vec::with_capacity(eligible.len());
    let mut run = 0usize;
    let mut open = false;
    for &e in eligible {
        if e {
            out.push(Some(run));
            open = true;
        } else {
            if open {
                run += 1;
                open = false;
            }
            out.push(None);
        }
    }
    out
}

/// Inclusive `(start, end)` history positions of each maximal run of eligible positions,
/// oldest first.
fn adjacent_runs(eligible: &[bool]) -> Vec<(usize, usize)> {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for (at, &e) in eligible.iter().enumerate() {
        if !e {
            continue;
        }
        match runs.last_mut() {
            Some(last) if last.1 + 1 == at => last.1 = at,
            _ => runs.push((at, at)),
        }
    }
    runs
}

/// Build the `Selection` a kernel proposal path accepts, or `None` when the endpoints are
/// not both verbatim (eligibility already rules that out, so this is a refusal, not a
/// panic). The accounting is read the same way `select` reads it, so `Selection::proposal`
/// finds the plan fresh.
fn selection(
    kernel: &Kernel,
    view: &RenderView,
    items: &[crate::history::Message],
    refs: &[Option<&MsgRef>],
    start: usize,
    end: usize,
    release: u64,
) -> Option<Selection> {
    let (Some(first), Some(last)) = (refs[start], refs[end]) else { return None };
    let span = &items[start..=end];
    let sources: Vec<SourceMessage> = span
        .iter()
        .map(|m| SourceMessage { msg: m.id, seq: m.seq, group: m.group, content: m.content.clone() })
        .collect();
    let source_text = span.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n");
    Some(Selection {
        store: kernel.identity().0,
        view: view.id,
        epoch: view.epoch,
        history_rev: view.history_rev,
        order: items.iter().map(|m| m.id).collect(),
        span: Some(SelectedSpan {
            start: RangePoint::Msg(first.clone()),
            end: RangePoint::Msg(last.clone()),
            covered: span.iter().map(|m| m.id).collect(),
            sources,
            accounted: span.iter().map(|m| kernel.accepted(m.id)).collect(),
            tier: tiers::SUMMARY,
            source_text,
            estimated_release: release,
        }),
    })
}
