//! Token budgeting: the only thing a host needs in order to decide *when* to ask
//! the kernel to compress.
//!
//! The kernel deliberately knows nothing about tokens: acceptance is about what is
//! accounted for, not about how large it is. Budgeting is a pure reading of the
//! rendered projection, so a host can apply a limit without the kernel having to
//! believe anything about a tokenizer it does not own.
//!
//! The estimator is a coarse size model (four characters per token), which is
//! deliberately conservative about what it claims: it is a *threshold* signal, not
//! an accounting of a model's context window.

use crate::kernel::RenderView;

/// Characters per token assumed by [`estimate_tokens`]. A host with a real
/// tokenizer should not use this; it exists so the demo and the tests agree on one
/// number.
pub const CHARS_PER_TOKEN: u64 = 4;

/// Growth, in estimated tokens, that makes a compaction nudge worthwhile. Flat by
/// design: the reference implementation measured a flat 50 000-token floor as the
/// useful threshold, and a proportional rule made small contexts nag and large ones
/// never trigger.
pub const NUDGE_GROWTH_TOKENS: u64 = 50_000;

/// Estimated tokens in `text`.
pub fn estimate_tokens(text: &str) -> u64 {
    (text.chars().count() as u64).div_ceil(CHARS_PER_TOKEN)
}

/// Estimated tokens the model would read for this projection. A summary slot costs
/// its summary text only: the material behind it is exactly what the summary
/// replaced, so counting both would double-bill the same context.
pub fn view_tokens(view: &RenderView) -> u64 {
    view.slots
        .iter()
        .map(|slot| match slot {
            crate::kernel::RenderSlot::Message { msg } => estimate_tokens(&msg.content),
            crate::kernel::RenderSlot::Summary { summary, .. } => estimate_tokens(summary),
        })
        .sum()
}

/// Tokens still available under `limit`. Saturates at zero: being over budget is
/// not a negative headroom, it is no headroom.
pub fn headroom(view: &RenderView, limit: u64) -> u64 {
    limit.saturating_sub(view_tokens(view))
}

/// Whether the projection no longer fits.
pub fn over_budget(view: &RenderView, limit: u64) -> bool {
    view_tokens(view) > limit
}

/// Whether enough has been appended since the last compaction to be worth another
/// one. `tokens_at_last` is whatever the host recorded at its last accepted commit.
pub fn nudge_due(tokens_now: u64, tokens_at_last: u64) -> bool {
    tokens_now.saturating_sub(tokens_at_last) >= NUDGE_GROWTH_TOKENS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::History;
    use crate::kernel::{Disposition, FoldRange, Kernel, Op, ProposalDef};
    use crate::ProposalId;

    fn view_of(texts: &[&str]) -> (History, Kernel, crate::kernel::RenderView) {
        let mut h = History::new();
        for t in texts {
            h.append(*t);
        }
        let mut k = Kernel::new(&h);
        let v = k.issue_render_view(&h).unwrap();
        (h, k, v)
    }

    #[test]
    fn a_summary_costs_only_its_own_text() {
        // Discriminates: double-billing. The sources are gone from the projection, so
        // counting them again would make compaction look like it changed nothing.
        let (h, mut k, _) = view_of(&["aaaaaaaa", "bbbbbbbb"]);
        let view = k.issue_view(&h).unwrap();
        let v = k.view(view).unwrap();
        let ops = vec![Op::FoldRange {
            range: FoldRange {
                start: v.msg_ref_at(0).unwrap().into(),
                end: v.msg_ref_at(1).unwrap().into(),
            },
            children: vec![],
            summary: "short".to_string(),
            tier: 1,
        }];
        let disp = h.items().iter().map(|m| Disposition::cover(m.id, 0)).collect::<Vec<_>>();
        let p = k.prepare(&h, ProposalDef { id: ProposalId(1), base_view: view, ops, dispositions: disp }).unwrap();
        k.accept(&h, &p).unwrap();
        let rendered = k.issue_render_view(&h).unwrap();
        assert_eq!(view_tokens(&&rendered), estimate_tokens("short"));
    }

    #[test]
    fn the_nudge_is_flat_and_monotone() {
        assert!(!nudge_due(49_999, 0));
        assert!(nudge_due(50_000, 0));
        assert!(!nudge_due(10_000, 9_000), "growth, not absolute size, triggers it");
        assert!(!nudge_due(5, 9_000), "a shrinking context never nudges");
    }

    #[test]
    fn headroom_saturates_and_messages_are_counted() {
        let (h, mut k, _) = view_of(&["abcd", "efgh"]);
        let v = k.issue_render_view(&h).unwrap();
        let view = v;
        assert_eq!(view_tokens(&view), 2, "eight characters is two tokens");
        assert_eq!(headroom(&view, 1), 0, "over budget is no headroom, not negative");
        assert!(over_budget(&view, 1));
        assert!(!over_budget(&view, 2));
    }
}
