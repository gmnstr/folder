//! Typed host settings from outside the crate: a complete policy built by hand, and
//! the boundary rules a host relies on once it wires those values into its own loop.
//!
//! There is no profile and no default to import: this crate defines the surface and
//! the caller owns the numbers.
//!
//! One file, one binary, no filesystem access.

use acp_txn::budget;
use acp_txn::selection::SelectionPolicy;
use acp_txn::settings::{growth, Ratio, Settings, TierShares, TierThresholds};
use acp_txn::tiers;

/// A policy as an adapter would build one: every field named, nothing defaulted, and
/// synthetic numbers that belong to this test rather than to any host.
fn policy() -> Settings {
    Settings {
        nudge_growth_tokens: 10_000,
        min_growth_floor: 1_000,
        min_growth_ratio: Ratio::new(1, 2),
        tier_nudge_tokens: TierThresholds { t1: 10_000, t2: 16_000, t3: 24_000 },
        tier_mass_share: TierShares { t2: Some(Ratio::new(2, 5)), t3: None },
        max_context_pressure: Ratio::new(2, 5),
        min_pressure_benefit_tokens: 2_000,
        min_pressure_benefit_ratio: Ratio::new(1, 20),
        selection: SelectionPolicy::default(),
    }
}

// The surface is public and complete: a host supplies these fields, there is no
// parser behind them and no default to inherit.
#[test]
fn a_complete_policy_is_built_from_explicit_values() {
    let s = policy();
    assert_eq!(s.nudge_growth_tokens, 10_000);
    assert_eq!(s.min_growth_floor, 1_000);
    assert_eq!(s.min_growth_ratio, Ratio::new(1, 2));
    assert_eq!(s.tier_mass_share, TierShares { t2: Some(Ratio::new(2, 5)), t3: None });
    assert_eq!(s.max_context_pressure, Ratio::new(2, 5));
    assert_eq!(s.selection, SelectionPolicy::default());
    // The floor is derived from the two halves the caller gave, not from a default:
    // ceil(0.5 × 10 000) = 5 000 beats the absolute 1 000.
    assert_eq!(s.growth_floor(), 5_000);
}

// The thresholds are inclusive on both sides, and the gate is two-sided: the policy
// fires at its boundary values and not a token earlier on either side.
#[test]
fn boundary_rules_hold_through_the_public_surface() {
    let s = policy();
    assert!(!s.nudge_due(9_999, 5_000), "below the mass trigger");
    assert!(s.nudge_due(10_000, 5_000), "at the mass trigger");
    assert!(!s.nudge_due(10_000, 4_999), "below the growth floor");
    assert!(s.nudge_due(10_000, 5_001), "above the growth floor");
    assert!(!s.nudge_due(1_000_000, growth(5, 9_000)), "a shrinking context did not grow");

    assert!(!s.pressure_reached(79_999, 200_000));
    assert!(s.pressure_reached(80_000, 200_000));
    assert!(!s.pressure_benefit_sufficient(1_999, 40_000));
    assert!(s.pressure_benefit_sufficient(2_000, 40_000));

    assert!(!s.tier_nudge_due(tiers::ROLLUP, 39_999, 100_000), "share not met");
    assert!(s.tier_nudge_due(tiers::ROLLUP, 40_000, 100_000), "share met exactly");
    assert!(s.tier_nudge_due(tiers::ARCHIVE, 24_000, 100_000), "no share configured");
}

// A host that adopts the type and keeps the shipped flat gate gets exactly the gate
// `budget::nudge_due` applies: the seam does not change the old behaviour.
#[test]
fn the_flat_gate_matches_the_shipped_budget_wrapper() {
    let s = Settings {
        nudge_growth_tokens: budget::NUDGE_GROWTH_TOKENS,
        min_growth_floor: budget::NUDGE_GROWTH_TOKENS,
        min_growth_ratio: Ratio::ZERO,
        tier_nudge_tokens: TierThresholds { t1: 1, t2: 2, t3: 3 },
        tier_mass_share: TierShares { t2: None, t3: None },
        max_context_pressure: Ratio::ONE,
        min_pressure_benefit_tokens: 0,
        min_pressure_benefit_ratio: Ratio::ZERO,
        selection: SelectionPolicy::default(),
    };
    for (now, last) in [(0, 0), (49_999, 0), (50_000, 0), (5, 9_000), (120_000, 20_000)] {
        assert_eq!(
            s.nudge_due(growth(now, last), growth(now, last)),
            budget::nudge_due(now, last),
            "settings and budget disagree at {now}/{last}"
        );
    }
}

// Tier numbers are compatibility constants; the settings surface must key off them,
// never renumber them.
#[test]
fn tier_ids_keep_their_compatibility_values() {
    assert_eq!(tiers::SUMMARY, 1);
    assert_eq!(tiers::ROLLUP, 2);
    assert_eq!(tiers::ARCHIVE, 3);
    assert_eq!(tiers::DEEPEST, tiers::ARCHIVE);
    let s = policy();
    assert_eq!(s.tier_nudge_threshold(tiers::SUMMARY), Some(10_000));
    assert_eq!(s.tier_nudge_threshold(tiers::ARCHIVE), Some(24_000));
    assert_eq!(s.tier_nudge_threshold(tiers::ARCHIVE + 1), None);
}
