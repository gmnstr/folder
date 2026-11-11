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
//!
//! # Estimation is advisory, and the rule is replaceable
//!
//! Nothing the kernel decides depends on a token count. `Kernel::prepare`,
//! `Kernel::accept` and `Kernel::issue_view` take no cost, `ProposalDef` and `Op`
//! carry no cost field, and the kernel does not know this module exists
//! (`docs/kernel-v2-contract.md:206-215`, D8). A host that wants a different size
//! model supplies it through [`Estimator`]; the kernel is unaffected either way,
//! because the number only ever feeds a host-side threshold.
//!
//! [`CharsPerToken`] is the default and the only implementation in this crate. The
//! rule lives in exactly one place — its [`Estimator::tokens`]. [`estimate_tokens`]
//! is that call under the default rule, for callers that have no estimator of their
//! own; [`view_tokens`], [`headroom`] and [`over_budget`] take the estimator as a
//! parameter instead. A host that measured a span with its own model therefore
//! measures its budget with the same one: there is no entry point here that silently
//! applies the default to a caller who chose another.

use crate::kernel::RenderView;

/// Characters per token assumed by [`CharsPerToken`]. A host with a real tokenizer
/// should not use this; it exists so the demo and the tests agree on one number.
pub const CHARS_PER_TOKEN: u64 = 4;

/// What one piece of text costs, in estimated tokens.
///
/// This is the seam a host uses to replace the coarse character rule with a real
/// tokenizer, a conservative bound, or a per-model calibration. It is deliberately
/// one method with no context: a span's release is the sum over its messages, so an
/// estimator that depended on neighbouring text could not be applied one message at
/// a time, and the layer that uses this number does not have the whole projection
/// anyway.
///
/// Nothing here is authoritative. An estimate is compared against a floor a host
/// chose; it is not a model's context window, not a billed token count, and not a
/// kernel input.
pub trait Estimator {
    /// Estimated tokens in `text`.
    fn tokens(&self, text: &str) -> u64;
}

/// The default estimator: [`CHARS_PER_TOKEN`] characters per token, rounded up.
///
/// Rounded up rather than down so a non-empty text never costs zero tokens: an
/// estimate that can vanish would make a floor on released tokens unreachable for
/// exactly the short spans it is meant to refuse.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CharsPerToken;

impl Estimator for CharsPerToken {
    fn tokens(&self, text: &str) -> u64 {
        (text.chars().count() as u64).div_ceil(CHARS_PER_TOKEN)
    }
}

/// Growth, in estimated tokens, that makes a compaction nudge worthwhile. Flat by
/// design: the reference implementation measured a flat 50 000-token floor as the
/// useful threshold, and a proportional rule made small contexts nag and large ones
/// never trigger.
pub const NUDGE_GROWTH_TOKENS: u64 = 50_000;

/// Estimated tokens in `text`, under the default [`CharsPerToken`] rule.
///
/// One spelling of the rule lives in `<CharsPerToken as Estimator>::tokens`; this is
/// the shorthand for callers that have no estimator of their own. A caller that
/// does — anything that threads one through selection — should call that estimator
/// directly, so the number it compares against a floor is the number it computed.
pub fn estimate_tokens(text: &str) -> u64 {
    CharsPerToken.tokens(text)
}

/// Estimated tokens the model would read for this projection, as `estimator` measures
/// them. A summary slot costs its summary text only: the material behind it is
/// exactly what the summary replaced, so counting both would double-bill the same
/// context.
///
/// The total saturates. A sum that wrapped would turn a projection larger than any
/// representable budget into a small number, and every caller here compares against
/// a limit — so overflow has exactly one honest reading, "more than any limit".
pub fn view_tokens(view: &RenderView, estimator: &dyn Estimator) -> u64 {
    view.slots
        .iter()
        .map(|slot| match slot {
            crate::kernel::RenderSlot::Message { msg } => estimator.tokens(&msg.content),
            crate::kernel::RenderSlot::Summary { summary, .. } => estimator.tokens(summary),
        })
        .fold(0u64, u64::saturating_add)
}

/// Tokens still available under `limit`, measured with `estimator`. Saturates at zero:
/// being over budget is not a negative headroom, it is no headroom. Exactly fitting is
/// zero headroom and not over budget, so the two answers differ only when the
/// projection is strictly larger than the limit.
pub fn headroom(view: &RenderView, limit: u64, estimator: &dyn Estimator) -> u64 {
    limit.saturating_sub(view_tokens(view, estimator))
}

/// Whether the projection no longer fits, measured with `estimator`. Strict: a
/// projection of exactly `limit` tokens is not over budget.
pub fn over_budget(view: &RenderView, limit: u64, estimator: &dyn Estimator) -> bool {
    view_tokens(view, estimator) > limit
}

/// Whether enough has been appended since the last compaction to be worth another
/// one under a host's own growth gate. `tokens_at_last` is whatever the host recorded
/// at its last accepted commit.
///
/// The comparison is at-least, and a shrinking projection is no growth at all, so the
/// only way to reach the gate is to accumulate real tokens. [`nudge_due`] is this
/// function with [`NUDGE_GROWTH_TOKENS`]; a host that carries typed policy passes
/// [`crate::settings::Settings::nudge_growth_tokens`] instead.
pub fn nudge_due_with(threshold: u64, tokens_now: u64, tokens_at_last: u64) -> bool {
    tokens_now.saturating_sub(tokens_at_last) >= threshold
}

/// Whether enough has been appended since the last compaction to be worth another
/// one under the crate's flat default gate. `tokens_at_last` is whatever the host
/// recorded at its last accepted commit.
pub fn nudge_due(tokens_now: u64, tokens_at_last: u64) -> bool {
    nudge_due_with(NUDGE_GROWTH_TOKENS, tokens_now, tokens_at_last)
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
        assert_eq!(view_tokens(&&rendered, &CharsPerToken), estimate_tokens("short"));
    }

    #[test]
    fn the_nudge_is_flat_and_monotone() {
        assert!(!nudge_due(49_999, 0));
        assert!(nudge_due(50_000, 0));
        assert!(!nudge_due(10_000, 9_000), "growth, not absolute size, triggers it");
        assert!(!nudge_due(5, 9_000), "a shrinking context never nudges");
    }

    // The threshold a host configures replaces the flat default without changing the
    // rule: at-least comparison, growth measured between the two counts.
    #[test]
    fn a_configured_growth_gate_replaces_the_flat_default() {
        assert!(!nudge_due_with(8_000, 7_999, 0));
        assert!(nudge_due_with(8_000, 8_000, 0), "a smaller gate fires earlier");
        assert!(!nudge_due_with(8_000, 10_000, 9_000), "growth, not absolute size");
        assert!(!nudge_due_with(8_000, 5, 9_000), "a shrinking context never nudges");
        assert_eq!(nudge_due(50_000, 0), nudge_due_with(NUDGE_GROWTH_TOKENS, 50_000, 0));
    }

    #[test]
    fn headroom_saturates_and_messages_are_counted() {
        let (h, mut k, _) = view_of(&["abcd", "efgh"]);
        let v = k.issue_render_view(&h).unwrap();
        let view = v;
        assert_eq!(view_tokens(&view, &CharsPerToken), 2, "eight characters is two tokens");
        assert_eq!(headroom(&view, 1, &CharsPerToken), 0, "over budget is no headroom, not negative");
        assert!(over_budget(&view, 1, &CharsPerToken));
        assert!(!over_budget(&view, 2, &CharsPerToken));
    }

    #[test]
    fn the_budget_helpers_measure_with_the_estimator_they_are_given() {
        // Discriminates: a helper that applies the default rule regardless of its
        // parameter. A caller that selected a span with its own model must see that
        // model's number here too, or the two layers disagree in silence.
        struct TwiceChars;

        impl Estimator for TwiceChars {
            fn tokens(&self, text: &str) -> u64 {
                2 * text.chars().count() as u64
            }
        }

        let (h, mut k, _) = view_of(&["abcd"]);
        let view = k.issue_render_view(&h).unwrap();
        assert_eq!(view_tokens(&view, &CharsPerToken), 1);
        assert_eq!(view_tokens(&view, &TwiceChars), 8, "four characters, counted twice");
        assert_eq!(headroom(&view, 3, &CharsPerToken), 2);
        assert_eq!(headroom(&view, 3, &TwiceChars), 0, "the caller's model says it is over");
        assert!(!over_budget(&view, 3, &CharsPerToken));
        assert!(over_budget(&view, 3, &TwiceChars));
    }

    #[test]
    fn the_deficit_saturates_at_zero_and_never_wraps() {
        // Discriminates: unsigned deficit arithmetic. `view_tokens - limit` would wrap
        // to ~1.8e19 the moment the projection is over budget, and a host that spent
        // that number on a second limit would read it as a huge budget rather than as
        // none. Zero is the only honest answer: over budget means over, and the size of
        // the overshoot is not a headroom.
        let (h, mut k, _) = view_of(&["a message of forty characters, exactly!!"]);
        let view = k.issue_render_view(&h).unwrap();
        let used = view_tokens(&view, &CharsPerToken);
        assert_eq!(used, 10, "forty characters is ten tokens");
        assert_eq!(headroom(&view, 0, &CharsPerToken), 0, "no limit left is no headroom, not a wrap");
        assert_eq!(headroom(&view, used, &CharsPerToken), 0, "exactly full is no headroom either");
        assert_eq!(headroom(&view, used + 7, &CharsPerToken), 7, "under budget is the difference");
        assert!(over_budget(&view, used - 1, &CharsPerToken));
        assert!(!over_budget(&view, used, &CharsPerToken), "equal to the limit is not over it");
        // The deficit itself saturates to 0 in `headroom` and is reported as a
        // boolean in `over_budget`, so no figure here can underflow or wrap.
        assert_eq!(headroom(&view, u64::MAX - used, &CharsPerToken), u64::MAX - used - used);
    }

    #[test]
    fn an_overflowing_estimate_is_over_budget_not_headroom() {
        // Discriminates: unsigned summation. Two slots at 1<<63 sum to 0 modulo 2^64,
        // so a wrapping total reports a projection that costs more than any limit as
        // free — the host then reads a full budget where there is none. Overflow can
        // only mean "over", so the total saturates instead.
        struct Astronomical;

        impl Estimator for Astronomical {
            fn tokens(&self, _text: &str) -> u64 {
                1 << 63
            }
        }

        let (h, mut k, _) = view_of(&["abcd", "efgh"]);
        let view = k.issue_render_view(&h).unwrap();
        assert_eq!(view_tokens(&view, &Astronomical), u64::MAX, "the total saturates, never wraps");
        assert!(over_budget(&view, 1, &Astronomical));
        assert_eq!(headroom(&view, 1, &Astronomical), 0, "no headroom, not a wrapped surplus");
    }

    #[test]
    fn the_default_estimator_is_one_rule() {
        // Discriminates: a second spelling of the character rule. `estimate_tokens` is
        // the shorthand for `CharsPerToken`, so the two must agree on every input a
        // host could hand either one — including the rounded-up edge and a multi-byte
        // text, where counting bytes instead of characters would differ.
        let estimator = CharsPerToken;
        for text in ["", "a", "abcd", "abcde", "åäö", "åäöå", "a\nb\nc\nd\ne"] {
            assert_eq!(estimate_tokens(text), estimator.tokens(text), "{text:?}");
        }
        assert_eq!(estimate_tokens(""), 0, "empty text costs nothing");
        assert_eq!(estimate_tokens("a"), 1, "a partial token rounds up, never down to zero");
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 2);
        assert_eq!(estimate_tokens("åäö"), 1, "characters, not bytes: three characters");
    }
}
