//! Typed host settings: the compression policies a host owns, in one value.
//!
//! The kernel enforces what is accounted for, and it has no opinion about when a
//! host should compact, how much growth is worth a nudge, or what share of the
//! window a distillation must reach. `docs/contract.md` §6 lists those policies
//! together and says their values are not correctness guarantees. This module is
//! the typed form of a subset of that list, not a mirror of it: one [`Settings`]
//! value carrying the growth gate with its floor and ratio, the per-tier mass
//! thresholds and shares, the pressure band and pressure-benefit thresholds, and the
//! existing [`SelectionPolicy`] — plus the pure predicates that make those numbers
//! operational instead of decorative.
//!
//! The §6 recency and minimum-benefit policy areas are represented across this type
//! and [`SelectionPolicy`], and the units matter: [`SelectionPolicy::keep_recent`]
//! protects a count of recent *render slots* — not messages, not tokens, so
//! token-granular recent protection is not modelled here — while
//! [`SelectionPolicy::min_release`], together with
//! [`Settings::min_pressure_benefit_tokens`] and
//! [`Settings::min_pressure_benefit_ratio`], supplies the minimum-benefit gates: a
//! fold must release enough estimated tokens to be worth proposing, and a
//! pressure-band fold must show that much reclaimable mass. Summary-length limits are
//! not modelled: how long a summary may be is the host's instruction to its own
//! summariser, not a threshold this crate can check.
//!
//! The rest of §6 stays outside this value: opening-message pinning, nested
//! compression depth or tier ceilings, refold eligibility and tool-exchange handling
//! are host or structural rules — a depth cap is a ceiling on the tree, whereas the
//! per-tier mass thresholds above are triggers on when a rung is distilled — rather
//! than counters this type carries.
//!
//! This crate defines the surface, not the values. There is no parser, no
//! configuration file, no named profile and no `Settings::default()`: a caller that
//! wants a policy constructs the whole value and passes it in, so where the numbers
//! come from — an adapter's config loader, a command-line flag, a test — is the
//! caller's business, and no default regime can drift into the kernel behind one.
//! There is no runtime wiring either: nothing in the kernel consults these values,
//! and a host that ignores them keeps exactly the behaviour it had.
//!
//! ## Boundary semantics
//!
//! A policy is only reproducible if its boundaries are decided exactly. Each
//! comparison below is stated here once and pinned by a test:
//!
//! * **Shares are exact rationals.** [`Ratio`] stores a numerator and a denominator
//!   in lowest terms and compares by cross-multiplication in `u128`, so
//!   `pending / window >= share` is decided exactly, never through a float.
//! * **A threshold fires at its value, not after it.** `pending >= threshold`,
//!   `usage / window >= share` and `growth >= floor` are all at-least, so the
//!   boundary value itself triggers.
//! * **The growth floor rounds up.** A floor of `ratio × nudge` can be fractional
//!   while growth is an integer count, so `growth >= ratio × nudge` is exactly
//!   `growth >= ceil(ratio × nudge)`; [`Settings::growth_floor`] computes the latter.
//! * **The pressure-benefit share rounds half up.** A benefit floor of
//!   `ratio × window` is compared against an integer token count, so the share is
//!   rounded to the nearest token, halves away from zero — [`Ratio::scale_round`] —
//!   which is the convention the arithmetic these policies are expressed in uses.
//! * **Saturating, never wrapping.** Every product is formed in `u128` (where even
//!   `u64::MAX × u64::MAX` fits) and every result is clamped to `u64`, so no input
//!   can wrap a threshold to a small number.
//! * **A shrinking projection did not grow.** [`growth`] saturates at zero, which
//!   is how `budget::nudge_due` has always treated it.
//!
//! ## What is deliberately not modelled
//!
//! Cadence state (the last shown growth, a halved follow-up threshold, per-tier
//! last-shown marks), the first-sight bypass, an emergency threshold, truncation and
//! prompt text are host state or host text, not values this crate can check. Nor is
//! there a profile: which values an adapter runs with belongs to that adapter, in
//! its own repository.

use crate::selection::SelectionPolicy;
use crate::tiers;

/// An exact non-negative fraction, stored in lowest terms.
///
/// Ratios rather than `f64`: a share of a token count is a comparison, and a
/// comparison decided by cross-multiplication is exact, deterministic and free of
/// the rounding questions that a float threshold raises at the boundary.
///
/// ```
/// # use acp_txn::settings::Ratio;
/// assert_eq!(Ratio::new(40, 100), Ratio::new(2, 5));
/// assert!(Ratio::new(2, 5).at_least(8_000, 20_000));
/// assert!(!Ratio::new(2, 5).at_least(7_999, 20_000));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ratio {
    numerator: u64,
    denominator: u64,
}

impl Ratio {
    /// The zero share: no part of the whole.
    pub const ZERO: Ratio = Ratio { numerator: 0, denominator: 1 };
    /// The whole.
    pub const ONE: Ratio = Ratio { numerator: 1, denominator: 1 };

    /// `numerator / denominator`, reduced to lowest terms.
    ///
    /// # Panics
    ///
    /// Panics when `denominator` is zero. The check is a `const` assertion so a
    /// malformed ratio in a caller's policy table is a compile-time error rather
    /// than a runtime surprise.
    pub const fn new(numerator: u64, denominator: u64) -> Ratio {
        assert!(denominator != 0, "a ratio needs a non-zero denominator");
        let divisor = gcd(numerator, denominator);
        Ratio { numerator: numerator / divisor, denominator: denominator / divisor }
    }

    /// The numerator, after reduction.
    pub const fn numerator(&self) -> u64 {
        self.numerator
    }

    /// The denominator, after reduction. Never zero.
    pub const fn denominator(&self) -> u64 {
        self.denominator
    }

    /// `value / total >= self`, decided exactly.
    ///
    /// An empty whole satisfies no share, not even the zero share: there is nothing
    /// to be a share of, and the ratio is undefined there, which compares false. The
    /// guard lives here once instead of at every call site.
    pub fn at_least(&self, value: u64, total: u64) -> bool {
        // Both products are at most `u64::MAX²`, which fits in `u128`.
        total > 0
            && (value as u128) * (self.denominator as u128)
                >= (total as u128) * (self.numerator as u128)
    }

    /// `ceil(total × self)`, clamped to `u64`.
    ///
    /// This is the integer equivalent of comparing against a fractional threshold:
    /// `value >= total × self` for integer `value` exactly when
    /// `value >= ceil(total × self)`.
    pub fn scale_ceil(&self, total: u64) -> u64 {
        let product = (total as u128) * (self.numerator as u128);
        clamp_u64(product.div_ceil(self.denominator as u128))
    }

    /// `round(total × self)`, half away from zero, clamped to `u64`.
    ///
    /// The rounding convention for a share that becomes a token count: nearest
    /// token, halves rounded up.
    pub fn scale_round(&self, total: u64) -> u64 {
        let product = (total as u128) * (self.numerator as u128);
        let denominator = self.denominator as u128;
        let quotient = product / denominator;
        let remainder = product % denominator;
        let rounded = if remainder * 2 >= denominator { quotient + 1 } else { quotient };
        clamp_u64(rounded)
    }
}

/// Greatest common divisor, in `const` form so [`Ratio::new`] can be used in a
/// caller's constants. `gcd(0, d) == d`, which is what reduces `0/100` to `0/1`.
const fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let next = a % b;
        a = b;
        b = next;
    }
    a
}

const fn clamp_u64(value: u128) -> u64 {
    if value > u64::MAX as u128 {
        u64::MAX
    } else {
        value as u64
    }
}

/// Per-tier pending-mass thresholds, in estimated tokens.
///
/// One field per rung this crate names, looked up by [`crate::tiers`] constants. The
/// numbers are the caller's: this crate names the scale, not the trigger sizes. The
/// scale stays open above [`tiers::ARCHIVE`]; a host that runs deeper tiers adds its
/// own numbers rather than renumbering these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TierThresholds {
    /// [`tiers::SUMMARY`]: a first-level summary of verbatim messages.
    pub t1: u64,
    /// [`tiers::ROLLUP`]: a summary of summaries.
    pub t2: u64,
    /// [`tiers::ARCHIVE`]: a rollup of rollups.
    pub t3: u64,
}

impl TierThresholds {
    /// The threshold for `tier`, or `None` for a rung this crate does not name.
    pub fn for_tier(&self, tier: u8) -> Option<u64> {
        match tier {
            tiers::SUMMARY => Some(self.t1),
            tiers::ROLLUP => Some(self.t2),
            tiers::ARCHIVE => Some(self.t3),
            _ => None,
        }
    }
}

/// Optional per-tier share-of-window co-conditions.
///
/// This crate models them only for T2 and T3. `None` is the unset state — "the
/// threshold alone decides" — not a zero share, and the empty pair is written out by
/// the caller like every other value here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TierShares {
    /// [`tiers::ROLLUP`] mass as a share of the window.
    pub t2: Option<Ratio>,
    /// [`tiers::ARCHIVE`] mass as a share of the window.
    pub t3: Option<Ratio>,
}

impl TierShares {
    /// The share for `tier`, if one is configured.
    pub fn for_tier(&self, tier: u8) -> Option<Ratio> {
        match tier {
            tiers::ROLLUP => self.t2,
            tiers::ARCHIVE => self.t3,
            _ => None,
        }
    }
}

/// One host's compression settings.
///
/// Every field is policy: the kernel neither reads nor validates any of it, and this
/// type has no default. A policy that was never chosen is not a policy, so a caller
/// names every value — for [`Settings::selection`] that may be
/// [`SelectionPolicy::default()`], the advisory layer's own pre-existing default.
/// Which numbers an adapter runs with, and where it reads them from, belongs to the
/// adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Flat growth gate: the pending mass, in estimated tokens, at which a
    /// compaction becomes worth proposing. Window-independent by design.
    pub nudge_growth_tokens: u64,
    /// Absolute lower bound on the growth that must accumulate between nudges.
    pub min_growth_floor: u64,
    /// Proportional part of that floor, as a share of `nudge_growth_tokens`.
    pub min_growth_ratio: Ratio,
    /// Per-tier pending-mass thresholds.
    pub tier_nudge_tokens: TierThresholds,
    /// Per-tier share-of-window co-conditions.
    pub tier_mass_share: TierShares,
    /// Usage share of the window at which the pressure band is entered.
    pub max_context_pressure: Ratio,
    /// Absolute floor on the reclaimable tokens a pressure-band nudge needs.
    pub min_pressure_benefit_tokens: u64,
    /// Proportional part of that floor, as a share of the window.
    pub min_pressure_benefit_ratio: Ratio,
    /// What the advisory selection layer protects. Reused unchanged: this module
    /// only carries it, so a host has one value to hand to `selection::select`.
    pub selection: SelectionPolicy,
}

/// Growth since a reference point, saturating at zero.
///
/// A projection that shrank did not grow, so a negative difference is no evidence
/// for a nudge. `budget::nudge_due` has always computed growth this way.
pub fn growth(tokens_now: u64, tokens_at_last: u64) -> u64 {
    tokens_now.saturating_sub(tokens_at_last)
}

impl Settings {
    /// The growth that must accumulate between nudges:
    /// `max(min_growth_floor, ceil(min_growth_ratio × nudge_growth_tokens))`.
    ///
    /// The proportional half is scaled by the nudge cadence, not by the window: the
    /// growth interval stays flat on purpose.
    pub fn growth_floor(&self) -> u64 {
        self.min_growth_floor.max(self.min_growth_ratio.scale_ceil(self.nudge_growth_tokens))
    }

    /// Whether `growth` clears the floor.
    pub fn growth_sufficient(&self, growth: u64) -> bool {
        growth >= self.growth_floor()
    }

    /// Whether a compaction is due: enough pending mass *and* enough growth.
    ///
    /// Both halves are the policy's. A host that sets `nudge_growth_tokens` and
    /// `min_growth_floor` to [`crate::budget::NUDGE_GROWTH_TOKENS`] and leaves
    /// `min_growth_ratio` at [`Ratio::ZERO`] gets exactly
    /// [`crate::budget::nudge_due`], the flat gate this crate applied before the
    /// type existed.
    pub fn nudge_due(&self, pending: u64, growth: u64) -> bool {
        pending >= self.nudge_growth_tokens && self.growth_sufficient(growth)
    }

    /// Whether usage has entered the pressure band:
    /// `usage / window >= max_context_pressure`.
    ///
    /// Inside the band the ordinary growth gates are bypassed; this answers only
    /// the band question, not whether a nudge is worth making. An empty window is
    /// no evidence of pressure.
    pub fn pressure_reached(&self, usage: u64, window: u64) -> bool {
        self.max_context_pressure.at_least(usage, window)
    }

    /// The reclaimable tokens a pressure-band nudge must show to fire:
    /// `max(min_pressure_benefit_tokens, round(min_pressure_benefit_ratio × window))`.
    ///
    /// Nothing is subtracted for the summary the host has not written yet: the
    /// figure compared is the gross pending mass, as the caller measures it.
    pub fn min_pressure_benefit(&self, window: u64) -> u64 {
        self.min_pressure_benefit_tokens.max(self.min_pressure_benefit_ratio.scale_round(window))
    }

    /// Whether `benefit` reclaimable tokens clear the pressure-band floor.
    pub fn pressure_benefit_sufficient(&self, benefit: u64, window: u64) -> bool {
        benefit >= self.min_pressure_benefit(window)
    }

    /// Whether a pressure-band nudge is due: in the band and worth making.
    pub fn pressure_nudge_due(&self, pending: u64, usage: u64, window: u64) -> bool {
        self.pressure_reached(usage, window) && self.pressure_benefit_sufficient(pending, window)
    }

    /// The pending-mass threshold for `tier`, if this crate names that rung.
    pub fn tier_nudge_threshold(&self, tier: u8) -> Option<u64> {
        self.tier_nudge_tokens.for_tier(tier)
    }

    /// Whether `tier`'s configured share of the window is met.
    ///
    /// An unconfigured share is satisfied by definition. A configured one needs a
    /// non-empty window, which [`Ratio::at_least`] already refuses.
    pub fn tier_mass_share_ok(&self, tier: u8, pending: u64, window: u64) -> bool {
        match self.tier_mass_share.for_tier(tier) {
            None => true,
            Some(share) => share.at_least(pending, window),
        }
    }

    /// Whether `tier`'s pending mass justifies a distillation: at least its token
    /// threshold and, where configured, at least its share of the window.
    ///
    /// `false` for a rung this crate does not name, so an unknown tier never
    /// silently inherits another rung's number.
    pub fn tier_nudge_due(&self, tier: u8, pending: u64, window: u64) -> bool {
        match self.tier_nudge_threshold(tier) {
            None => false,
            Some(threshold) => {
                pending >= threshold && self.tier_mass_share_ok(tier, pending, window)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget;

    /// A complete policy, written out by hand with synthetic numbers. The crate
    /// supplies no defaults, so each test starts from explicit numbers it can reason
    /// about; every figure here is a property of the fixture, not of the crate, and
    /// none of them is a value any particular host is expected to use.
    fn explicit() -> Settings {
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

    // The value carries exactly what the caller wrote, and the derived floor is the
    // larger half: `ceil(0.5 × 10 000) = 5 000` beats the absolute 1 000.
    #[test]
    fn a_hand_built_policy_is_the_whole_input() {
        let s = explicit();
        assert_eq!(s.nudge_growth_tokens, 10_000);
        assert_eq!(s.tier_nudge_tokens, TierThresholds { t1: 10_000, t2: 16_000, t3: 24_000 });
        assert_eq!(s.tier_mass_share, TierShares { t2: Some(Ratio::new(2, 5)), t3: None });
        assert_eq!(s.max_context_pressure, Ratio::new(2, 5));
        assert_eq!(s.min_pressure_benefit_tokens, 2_000);
        assert_eq!(s.min_pressure_benefit_ratio, Ratio::new(1, 20));
        assert_eq!(s.selection, SelectionPolicy::default());
        assert_eq!(s.growth_floor(), 5_000);
    }

    // A host that adopts the type with the shipped flat gate must get the gate this
    // crate applied before the type existed: the same four cases `budget` asserts.
    #[test]
    fn the_flat_gate_matches_the_shipped_budget_wrapper() {
        let s = Settings {
            nudge_growth_tokens: budget::NUDGE_GROWTH_TOKENS,
            min_growth_floor: budget::NUDGE_GROWTH_TOKENS,
            min_growth_ratio: Ratio::ZERO,
            // Irrelevant to this gate; any explicit numbers complete the value.
            tier_nudge_tokens: TierThresholds { t1: 1, t2: 2, t3: 3 },
            tier_mass_share: TierShares { t2: None, t3: None },
            max_context_pressure: Ratio::ONE,
            min_pressure_benefit_tokens: 0,
            min_pressure_benefit_ratio: Ratio::ZERO,
            selection: SelectionPolicy::default(),
        };
        assert_eq!(s.growth_floor(), budget::NUDGE_GROWTH_TOKENS);
        for (now, last) in [(49_999, 0), (50_000, 0), (10_000, 9_000), (5, 9_000)] {
            assert_eq!(
                s.nudge_due(growth(now, last), growth(now, last)),
                budget::nudge_due(now, last),
                "settings and budget disagree at {now}/{last}"
            );
        }
        assert!(!s.growth_sufficient(49_999));
        assert!(s.growth_sufficient(50_000));
    }

    // Below, at and above both halves of the gate.
    #[test]
    fn the_growth_gate_triggers_at_its_threshold() {
        let s = explicit();
        assert!(!s.nudge_due(9_999, 5_000), "below the mass trigger");
        assert!(s.nudge_due(10_000, 5_000), "at the mass trigger");
        assert!(s.nudge_due(11_000, 5_000), "above the mass trigger");
        assert!(!s.nudge_due(10_000, 4_999), "below the growth floor");
        assert!(s.nudge_due(10_000, 5_001), "above the growth floor");
    }

    // No growth is no evidence, and a shrinking projection is no growth — neither
    // can fire however much pending mass sits there.
    #[test]
    fn zero_and_shrinking_growth_never_nudge() {
        let s = explicit();
        assert_eq!(growth(0, 0), 0);
        assert_eq!(growth(5, 9_000), 0, "a shrinking projection did not grow");
        assert!(!s.nudge_due(1_000_000, growth(5, 9_000)));
        assert!(!s.nudge_due(1_000_000, 0));
        assert!(!budget::nudge_due_with(8_000, 5, 9_000));
    }

    // The floor is the larger of its two halves, and the comparison is at-least.
    #[test]
    fn the_growth_floor_is_the_larger_of_the_two_halves() {
        let s = Settings {
            min_growth_floor: 1_000,
            min_growth_ratio: Ratio::new(1, 2),
            ..explicit()
        };
        assert_eq!(s.growth_floor(), 5_000, "the ratio half wins here");
        assert!(!s.growth_sufficient(4_999));
        assert!(s.growth_sufficient(5_000));

        let s = Settings {
            min_growth_floor: 9_000,
            min_growth_ratio: Ratio::new(1, 2),
            ..explicit()
        };
        assert_eq!(s.growth_floor(), 9_000, "the absolute half wins here");
    }

    // A fractional floor rounds up, because the growth count it is compared
    // against is an integer: 10 000/3 = 3 333.33… becomes 3 334.
    #[test]
    fn a_fractional_growth_floor_rounds_up() {
        let s =
            Settings { min_growth_floor: 0, min_growth_ratio: Ratio::new(1, 3), ..explicit() };
        assert_eq!(s.growth_floor(), 3_334);
        assert!(!s.growth_sufficient(3_333));
        assert!(s.growth_sufficient(3_334));
    }

    // The pressure band is entered at the configured share, exactly and without a
    // float: 40% of 200 000 is 80 000, and 40% of 1 000 001 is 400 000.4.
    #[test]
    fn pressure_is_reached_at_the_configured_share() {
        let s = explicit();
        assert!(!s.pressure_reached(79_999, 200_000));
        assert!(s.pressure_reached(80_000, 200_000));
        assert!(s.pressure_reached(80_001, 200_000));
        assert!(!s.pressure_reached(400_000, 1_000_001), "0.3999996... is below the share");
        assert!(s.pressure_reached(400_001, 1_000_001));
        assert!(!s.pressure_reached(0, 0));
    }

    // The benefit floor is the larger of the absolute 2 000 and 5% of the window,
    // and the 5% half rounds half up.
    #[test]
    fn the_pressure_benefit_floor_takes_the_larger_half() {
        let s = explicit();
        assert_eq!(s.min_pressure_benefit(10_000), 2_000, "5% is only 500");
        assert_eq!(
            s.min_pressure_benefit(20_000),
            2_000,
            "5% is 1 000, below the absolute floor"
        );
        assert_eq!(s.min_pressure_benefit(40_000), 2_000, "the two halves tie");
        assert_eq!(s.min_pressure_benefit(100_000), 5_000);
        assert_eq!(s.min_pressure_benefit(1_000_000), 50_000);
        assert_eq!(s.min_pressure_benefit(89_990), 4_500, "4 499.5 rounds up");

        assert!(!s.pressure_benefit_sufficient(1_999, 10_000));
        assert!(s.pressure_benefit_sufficient(2_000, 10_000));
        assert!(!s.pressure_benefit_sufficient(49_999, 1_000_000));
        assert!(s.pressure_benefit_sufficient(50_000, 1_000_000));
    }

    // Both halves of the pressure rule, composed: in the band and worth folding.
    #[test]
    fn a_pressure_nudge_needs_both_the_band_and_the_benefit() {
        let s = explicit();
        assert!(!s.pressure_nudge_due(10_000, 15_999, 40_000), "outside the band");
        assert!(!s.pressure_nudge_due(1_999, 16_000, 40_000), "in the band, sub-floor benefit");
        assert!(s.pressure_nudge_due(2_000, 16_000, 40_000));
    }

    // The T2 share vetoes a threshold that is met: 16 000 pending passes the
    // threshold but not 40% of a 100 000-token window.
    #[test]
    fn the_tier_two_share_vetoes_a_threshold_that_is_met() {
        let s = explicit();
        assert!(!s.tier_nudge_due(tiers::ROLLUP, 39_999, 100_000), "share not met");
        assert!(s.tier_nudge_due(tiers::ROLLUP, 40_000, 100_000), "share met exactly");
        assert!(!s.tier_nudge_due(tiers::ROLLUP, 16_000, 100_000), "threshold met, share not");
        assert!(!s.tier_nudge_due(tiers::ROLLUP, 100_000, 0), "no window, no share");
        // T3 has no share in this fixture, so its threshold alone decides.
        assert!(!s.tier_nudge_due(tiers::ARCHIVE, 23_999, 100_000));
        assert!(s.tier_nudge_due(tiers::ARCHIVE, 24_000, 100_000));
        // T1 has no share either.
        assert!(!s.tier_nudge_due(tiers::SUMMARY, 9_999, 100_000));
        assert!(s.tier_nudge_due(tiers::SUMMARY, 10_000, 100_000));
    }

    // Thresholds are keyed by the crate's rung constants, and those constants keep
    // their compatibility values: this module must not renumber the scale.
    #[test]
    fn tier_thresholds_are_looked_up_by_the_crates_rungs() {
        assert_eq!((tiers::SUMMARY, tiers::ROLLUP, tiers::ARCHIVE), (1, 2, 3));
        let s = explicit();
        assert_eq!(s.tier_nudge_threshold(tiers::SUMMARY), Some(10_000));
        assert_eq!(s.tier_nudge_threshold(tiers::ROLLUP), Some(16_000));
        assert_eq!(s.tier_nudge_threshold(tiers::ARCHIVE), Some(24_000));
        assert_eq!(s.tier_nudge_threshold(0), None);
        assert_eq!(s.tier_nudge_threshold(tiers::ARCHIVE + 1), None);
        assert!(!s.tier_nudge_due(9, 1_000_000, 1_000_000), "an unnamed rung never fires");
    }

    // Ratios reduce, compare exactly, and expose their reduced parts.
    #[test]
    fn ratios_are_exact_and_normalised() {
        assert_eq!(Ratio::new(40, 100), Ratio::new(2, 5));
        assert_eq!(Ratio::new(12, 18), Ratio::new(2, 3));
        assert_eq!(Ratio::new(0, 5), Ratio::ZERO);
        assert_eq!(Ratio::ZERO.numerator(), 0);
        assert_eq!(Ratio::ZERO.denominator(), 1);
        assert_eq!(Ratio::ONE.denominator(), 1);

        assert!(Ratio::new(2, 5).at_least(8_000, 20_000));
        assert!(!Ratio::new(2, 5).at_least(7_999, 20_000));
        assert!(!Ratio::ZERO.at_least(0, 0), "an empty whole satisfies no share");
        assert!(!Ratio::ZERO.at_least(1, 0));
    }

    // Scaling is where the arithmetic could wrap: it must clamp instead.
    #[test]
    fn scaling_saturates_instead_of_wrapping() {
        assert_eq!(Ratio::ONE.scale_ceil(u64::MAX), u64::MAX);
        assert_eq!(Ratio::ONE.scale_round(u64::MAX), u64::MAX);
        assert_eq!(Ratio::new(u64::MAX, u64::MAX), Ratio::ONE);
        assert_eq!(Ratio::new(u64::MAX, 1).scale_ceil(2), u64::MAX);
        assert_eq!(Ratio::new(u64::MAX, 1).scale_round(2), u64::MAX);
        assert_eq!(Ratio::new(1, 2).scale_ceil(3), 2);
        assert_eq!(Ratio::new(1, 2).scale_round(3), 2);
        assert_eq!(Ratio::new(1, 2).scale_round(1), 1, "0.5 rounds up");
    }
}
