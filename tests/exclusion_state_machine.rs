//! Generated state-machine test of the exclusion-establishment construction.
//! Adapted from the archived probe to commit kernel-owned exclusion obligations.
//!
//! Sampled correspondence with AcpFormal `establish_invariant` (not a Rust proof):
//!   for sampled reachable, renderable kernel states and messages `m` of
//!   its current history, the proposal `excludeP(S, m)` — unfold every rendered block
//!   whose transitive provenance contains `m`, explicitly omit `m`, carry everything
//!   else — prepared with fresh references against a fresh view, is accepted
//!   (`Committed` or `NoOp`); afterwards the projection renders, the structural
//!   exclusion invariant holds for every message excluded so far, and the visible-message
//!   and rendered-block *sets* equal the prediction derived from the recorded state.
//!   Predictions use the kernel's recorded accounting and block graph, not an
//!   independent provenance model. Summary text is not checked for excluded content.
//!
//! Also checked after generated transitions (which must render): the structural exclusion
//! invariant (AcpFormal `safe_preserved`), with the generator respecting that theorem's
//! hypotheses (no new block whose transitive provenance meets E, no explicit retain of an
//! excluded message; unfold is unrestricted). Transitions cover folds, explicit ranges,
//! block actions, rewrites with their reconciliation, and frontier decompositions — a
//! rollup split into copy parts, each reusing the summary of the block it copies, which
//! is the frontier shape D11–D12 accept. Rewrites are followed by the repair proposal a
//! host owes after reconciliation, so the machine keeps stepping in renderable states,
//! and a committed decomposition always forces a rewrite next, so that pairing is
//! exercised rather than sampled.
//!
//! Rewrites also check the locality law independently of the kernel's own answer: every
//! block is still in the table afterwards, a block that was live survives exactly when
//! the material its transitive provenance names is unchanged, and a tombstone is never
//! revived. Both directions are failures — a live block whose material moved, and a
//! block invalidated although nothing it stands on changed. The generator never groups
//! messages, so the kernel's group-shape rule cannot fire here; it is pinned by the
//! settlement tests in `tests/frontier.rs`.
//!
//! Dependency-free (xorshift PRNG). Run
//! `cargo test --release --test exclusion_state_machine -- --nocapture`.
//! `ACP_SM_SEEDS` and `ACP_SM_STEPS` override the defaults.

use std::collections::{BTreeMap, BTreeSet};

use folder_core::history::{Authored, History};
use folder_core::journal::Host;
use folder_core::kernel::{
    AcceptOutcome, Accounted, BlockStatus, Disposition, FoldRange, FrontierPart, OmitReason, Op,
    ProposalDef, Reconciliation, Rendered, Retirement,
};
use folder_core::{BlockId, MsgId, ProposalId};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.next() % 100 < pct
    }
}

struct Sm {
    host: Host,
    h: History,
    excluded: BTreeSet<MsgId>,
    next_proposal: u64,
    /// Set by a committed decomposition, cleared by the rewrite it forces. Keeping it
    /// here rather than relying on the random draw is what makes the interaction
    /// between decomposition and reconciliation a guaranteed one.
    decomposed: Option<Vec<BlockId>>,
    trace: Vec<String>,
    stats: BTreeMap<&'static str, u64>,
}

#[derive(Debug)]
struct Failure {
    seed: u64,
    what: String,
    trace: Vec<String>,
}

type Res<T> = Result<T, String>;

/// What a block stood on before a rewrite: the material its transitive provenance names,
/// the status that retires it into another block, and the edges those names are read
/// from. Invalidation is a closure over exactly these, so the snapshot has to carry them
/// or the locality oracle could not tell a cascade from an over-reach.
struct Material {
    fingerprint: Vec<(MsgId, Option<(u64, String)>)>,
    status: BlockStatus,
    children: Vec<BlockId>,
    copied: Vec<BlockId>,
}

impl Sm {
    fn new(n: usize) -> Sm {
        let mut h = History::new();
        for i in 0..n {
            h.append(format!("message {}", i + 1));
        }
        let host = Host::bootstrap(h.clone()).unwrap();
        Sm {
            host,
            h,
            excluded: BTreeSet::new(),
            next_proposal: 1,
            decomposed: None,
            trace: vec![],
            stats: BTreeMap::new(),
        }
    }

    fn bump(&mut self, k: &'static str) {
        *self.stats.entry(k).or_default() += 1;
    }

    fn ids(&self) -> Vec<MsgId> {
        self.h.items().iter().map(|m| m.id).collect()
    }

    fn accepted(&self, m: MsgId) -> Accounted {
        self.host.kernel.state().accounting.get(&m).copied().unwrap_or(Accounted { retain: true, cover: None, omit: None })
    }

    /// Transitive provenance P(b), from the kernel's own block records.
    fn prov(&self, b: BlockId) -> BTreeSet<MsgId> {
        let mut out = BTreeSet::new();
        let mut stack = vec![b];
        let mut seen = BTreeSet::new();
        while let Some(x) = stack.pop() {
            if !seen.insert(x) {
                continue;
            }
            if let Some(bl) = self.host.kernel.state().blocks.get(&x) {
                out.extend(bl.sources.iter().map(|s| s.id));
                stack.extend(bl.children.iter().copied());
                stack.extend(bl.copied.iter().copied());
            }
        }
        out
    }

    fn active_blocks(&self) -> Vec<BlockId> {
        self.host.kernel.state().blocks.iter().filter(|(_, b)| b.is_active()).map(|(id, _)| *id).collect()
    }

    /// The material a block names, as a fingerprint: every message in its transitive
    /// provenance with the identity a rewrite can change. Two fingerprints are equal
    /// exactly when the rewrite left everything that block stands on untouched.
    fn fingerprint(&self, b: BlockId) -> Vec<(MsgId, Option<(u64, String)>)> {
        self.prov(b)
            .into_iter()
            .map(|m| (m, self.h.get(m).map(|msg| (msg.seq.0, msg.content.clone()))))
            .collect()
    }

    fn snapshot(&self) -> BTreeMap<BlockId, Material> {
        self.host
            .kernel
            .state()
            .blocks
            .iter()
            .map(|(b, block)| {
                (
                    *b,
                    Material {
                        fingerprint: self.fingerprint(*b),
                        status: block.status.clone(),
                        children: block.children.clone(),
                        copied: block.copied.clone(),
                    },
                )
            })
            .collect()
    }

    /// The blocks the snapshot says a block depends on: its children, the block it
    /// copies, the parent it was consumed by and the parts that replaced it.
    fn dependencies(block: &Material) -> Vec<BlockId> {
        let mut dependencies: Vec<BlockId> = block.children.iter().chain(block.copied.iter()).copied().collect();
        match &block.status {
            BlockStatus::Retired(Retirement::Consumed(parent)) => dependencies.push(*parent),
            BlockStatus::Retired(Retirement::Decomposed { into }) => dependencies.extend(into.iter().copied()),
            _ => {}
        }
        dependencies
    }

    /// The locality law, checked independently of the kernel's answer: nothing is
    /// deleted, a tombstone is never revived, and a block is invalidated exactly when its
    /// own material moved or something it depends on was invalidated. The expected set is
    /// computed as the same least closure the contract states, from the pre-rewrite
    /// snapshot and the post-rewrite material — not from the kernel's verdict. Treating a
    /// change as no change, and invalidating a block whose own material and dependencies
    /// both survived, are both failures.
    /// The generator never groups messages, so the kernel's group-shape rule cannot fire
    /// here; that rule is pinned by the settlement tests in `tests/frontier.rs`.
    fn locality(&self, before: &BTreeMap<BlockId, Material>) -> Res<()> {
        let blocks = &self.host.kernel.state().blocks;
        for b in before.keys() {
            if !blocks.contains_key(b) {
                return Err(format!("locality: block {b:?} vanished; invalidation must retire, not delete"));
            }
        }
        let mut invalid: BTreeSet<BlockId> = before
            .iter()
            .filter(|(b, block)| block.status == BlockStatus::Retired(Retirement::Invalidated) || &self.fingerprint(**b) != &block.fingerprint)
            .map(|(b, _)| *b)
            .collect();
        loop {
            let mut grew = false;
            for (b, block) in before {
                if invalid.contains(b) {
                    continue;
                }
                let depends_on_invalid = Self::dependencies(block)
                    .into_iter()
                    .any(|dependency| invalid.contains(&dependency) || !blocks.contains_key(&dependency));
                if depends_on_invalid {
                    invalid.insert(*b);
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        for (b, block) in before {
            let is_tombstone = blocks[b].is_invalidated();
            if block.status == BlockStatus::Retired(Retirement::Invalidated) && !is_tombstone {
                return Err(format!("locality: tombstone {b:?} was revived"));
            }
            if invalid.contains(b) && !is_tombstone {
                return Err(format!("locality: block {b:?} lost material or a dependency but survived"));
            }
            if !invalid.contains(b) && is_tombstone {
                return Err(format!(
                    "locality: block {b:?} kept its material and its dependencies but was invalidated"
                ));
            }
        }
        Ok(())
    }

    fn projection(&self) -> Option<(BTreeSet<MsgId>, BTreeSet<BlockId>)> {
        let r = self.host.kernel.render(&self.h).ok()?;
        let mut v = BTreeSet::new();
        let mut b = BTreeSet::new();
        for item in r {
            match item {
                Rendered::Message { msg, .. } => {
                    v.insert(msg);
                }
                Rendered::Summary { block, .. } => {
                    b.insert(block);
                }
            }
        }
        Some((v, b))
    }

    /// Structural exclusion invariant: no excluded message verbatim, no rendered
    /// summary with an excluded message in its provenance.
    fn check_safe(&mut self) -> Res<()> {
        if self.host.kernel.state().excluded != self.excluded {
            return Err(format!("kernel obligations {:?} != reference {:?}", self.host.kernel.state().excluded, self.excluded));
        }
        let (v, bs) = self.projection().ok_or("projection is unrenderable")?;
        for m in &self.excluded {
            if v.contains(m) {
                return Err(format!("excluded {m:?} renders verbatim"));
            }
        }
        for b in bs {
            let p = self.prov(b);
            if let Some(m) = p.intersection(&self.excluded).next() {
                return Err(format!("rendered block {b:?} has excluded {m:?} in its provenance"));
            }
        }
        Ok(())
    }

    fn submit(&mut self, label: String, ops: Vec<Op>, d: Vec<Disposition>) -> Res<AcceptOutcome> {
        let view = self.host.kernel.issue_view(&self.h).map_err(|e| format!("issue_view: {e:?}"))?;
        let id = self.next_proposal;
        self.next_proposal += 1;
        let p = self
            .host
            .kernel
            .prepare(&self.h, ProposalDef { id: ProposalId(id), base_view: view, ops, dispositions: d })
            .map_err(|e| format!("prepare: {e:?}"))?;
        let out = self.host.kernel.accept(&self.h, &p).map_err(|e| format!("accept: {e:?}"))?;
        self.trace.push(label);
        Ok(out)
    }

    fn carry_except(&self, set: &BTreeMap<MsgId, Disposition>) -> Vec<Disposition> {
        self.ids().into_iter().map(|m| set.get(&m).cloned().unwrap_or(Disposition::carry(m))).collect()
    }

    fn ref_at(&mut self, index: usize) -> Option<folder_core::kernel::MsgRef> {
        let view = self.host.kernel.issue_view(&self.h).ok()?;
        self.host.kernel.view(view)?.msg_ref_at(index)
    }

    // ----- generated transitions (a refusal is not a failure; it is skipped) -----

    fn gen_append(&mut self) {
        let n = self.h.len() + 1;
        self.h.append(format!("appended {n}"));
        self.trace.push(format!("append -> len {}", self.h.len()));
        self.bump("append");
    }

    fn gen_disposition(&mut self, rng: &mut Rng) {
        let ids = self.ids();
        if ids.is_empty() {
            return;
        }
        let m = ids[rng.below(ids.len())];
        let d = if rng.chance(50) && !self.excluded.contains(&m) {
            Disposition::retain(m)
        } else {
            Disposition::omit(m, OmitReason::PolicyBudget)
        };
        let label = format!("explicit {d:?}");
        let set = BTreeMap::from([(m, d)]);
        if self.submit(label, vec![], self.carry_except(&set)).is_ok() {
            self.bump("explicit");
        }
    }

    /// Fold whole blocks into a rollup whose provenance is exactly its children.
    /// This is the shape a caller-directed decomposition splits again: one copy part
    /// per child stands for exactly the material that child stood for. Without a
    /// block of this shape the decomposition transition would never have a target,
    /// because a fold over messages also records those messages as its own sources.
    fn gen_rollup(&mut self, rng: &mut Rng) {
        let mut pool: Vec<BlockId> = Vec::new();
        for blk in self.active_blocks() {
            let p = self.prov(blk);
            if p.is_empty() || p.iter().any(|m| self.excluded.contains(m)) {
                continue;
            }
            pool.push(blk);
        }
        if pool.is_empty() {
            return;
        }
        let want = 1 + rng.below(pool.len().min(3));
        let mut children: Vec<BlockId> = Vec::new();
        for _ in 0..want {
            if pool.is_empty() {
                break;
            }
            let i = rng.below(pool.len());
            children.push(pool.swap_remove(i));
        }
        // A child's material may not also be another child's: the parts a later
        // decomposition builds would otherwise intersect.
        let mut seen: BTreeSet<MsgId> = BTreeSet::new();
        children.retain(|c| {
            let p = self.prov(*c);
            if p.iter().any(|m| seen.contains(m)) {
                return false;
            }
            seen.extend(p);
            true
        });
        if children.is_empty() {
            return;
        }
        let tier = children
            .iter()
            .map(|c| self.host.kernel.state().blocks[c].tier.saturating_add(1))
            .max()
            .unwrap_or(1);
        let summary = format!("P{}", self.next_proposal);
        let label = format!("rollup children={children:?}");
        let op = Op::Fold { sources: Vec::new(), children: children.clone(), summary, tier };
        if self.submit(label, vec![op], self.carry_except(&BTreeMap::new())).is_ok() {
            self.bump("fold");
        }
    }

    fn gen_fold(&mut self, rng: &mut Rng) {
        if rng.chance(35) {
            self.gen_rollup(rng);
            return;
        }
        let ids = self.ids();
        let free: Vec<usize> = (0..ids.len())
            .filter(|&i| self.accepted(ids[i]).cover.is_none() && !self.excluded.contains(&ids[i]))
            .collect();
        if free.is_empty() {
            return;
        }
        let mut chosen: Vec<usize> = free.into_iter().filter(|_| rng.chance(40)).collect();
        if chosen.is_empty() {
            return;
        }
        chosen.sort();
        let refs: Option<Vec<_>> = chosen.iter().map(|&i| self.ref_at(i)).collect();
        let Some(refs) = refs else { return };
        let mut set = BTreeMap::new();
        let mut any_cover = false;
        for &i in &chosen {
            let m = ids[i];
            let d = match rng.below(4) {
                0 => Disposition::pinned_cover(m, 0),
                1 => Disposition::omit(m, OmitReason::PolicyBudget),
                2 => Disposition::retain(m),
                _ => Disposition::cover(m, 0),
            };
            any_cover |= d.cover.is_some();
            set.insert(m, d);
        }
        if !any_cover {
            set.insert(ids[chosen[0]], Disposition::cover(ids[chosen[0]], 0));
        }
        let s = format!("S{}", self.next_proposal);
        let op = Op::Fold { sources: refs, children: vec![], summary: s, tier: 1 };
        let label = format!("fold sources={chosen:?} {:?}", set.values().collect::<Vec<_>>());
        if self.submit(label, vec![op], self.carry_except(&set)).is_ok() {
            self.bump("fold");
        }
    }

    fn gen_range(&mut self, rng: &mut Rng) {
        let ids = self.ids();
        if ids.is_empty() {
            return;
        }
        let a = rng.below(ids.len());
        let b = a + rng.below((ids.len() - a).min(4));
        let window: BTreeSet<MsgId> = ids[a..=b].iter().copied().collect();
        if window.iter().any(|m| self.excluded.contains(m)) {
            return;
        }
        // children: active blocks whose whole transitive span lies inside the window
        let mut children = vec![];
        let mut tier = 1u8;
        for blk in self.active_blocks() {
            let p = self.prov(blk);
            let pos: Vec<usize> = p.iter().filter_map(|m| self.h.position(*m)).collect();
            if pos.is_empty() {
                continue;
            }
            let (lo, hi) = (*pos.iter().min().unwrap(), *pos.iter().max().unwrap());
            if lo >= a && hi <= b {
                if p.iter().any(|m| self.excluded.contains(m)) {
                    return; // would bring excluded provenance into a rendered block
                }
                tier = tier.max(self.host.kernel.state().blocks[&blk].tier.saturating_add(1));
                children.push(blk);
            }
        }
        let (Some(start), Some(end)) = (self.ref_at(a), self.ref_at(b)) else { return };
        let mut set = BTreeMap::new();
        for &m in &window {
            let carried = self.accepted(m).cover.map(|c| children.contains(&c)).unwrap_or(false);
            if !carried {
                let d = if rng.chance(25) { Disposition::pinned_cover(m, 0) } else { Disposition::cover(m, 0) };
                set.insert(m, d);
            }
        }
        let s = format!("R{}", self.next_proposal);
        let op = Op::FoldRange { range: FoldRange { start: start.into(), end: end.into() }, children: children.clone(), summary: s, tier };
        let label = format!("range [{a}..={b}] children={children:?}");
        if self.submit(label, vec![op], self.carry_except(&set)).is_ok() {
            self.bump("range");
        }
    }

    fn gen_block_action(&mut self, rng: &mut Rng) {
        let act = self.active_blocks();
        if act.is_empty() {
            return;
        }
        let blk = act[rng.below(act.len())];
        let Some(r) = self.host.kernel.block_ref(blk) else { return };
        let (op, k) = match rng.below(3) {
            0 => (Op::Unfold { block: r }, "unfold"),
            1 => (Op::Restore { block: r }, "restore"),
            _ => (Op::Refold { block: r, summary: format!("F{}", self.next_proposal), tier: None }, "refold"),
        };
        let label = format!("{k} {blk:?}");
        if self.submit(label, vec![op], self.carry_except(&BTreeMap::new())).is_ok() {
            self.bump(k);
        }
    }

    /// Replace a rollup with a caller-directed frontier. Every part copies one of the
    /// rollup's children, so each part stands for exactly the material that child
    /// stood for: the messages that render, and the material each summary stands on,
    /// are unchanged by the commit even though the block ids are new.
    fn gen_decompose(&mut self, rng: &mut Rng) {
        let candidates: Vec<BlockId> = self
            .active_blocks()
            .into_iter()
            .filter(|b| {
                let bl = &self.host.kernel.state().blocks[b];
                bl.sources.is_empty() && !bl.children.is_empty()
            })
            .collect();
        if candidates.is_empty() {
            return;
        }
        let target = candidates[rng.below(candidates.len())];
        // Every part must inherit at least one message the target currently covers:
        // a part nothing claims would lose material and is refused as an uncovered
        // block. Children whose material the target does not cover are left out.
        let covered: BTreeSet<MsgId> = self
            .ids()
            .into_iter()
            .filter(|m| self.accepted(*m).cover == Some(target))
            .collect();
        let mut children: Vec<BlockId> = Vec::new();
        let mut seen: BTreeSet<MsgId> = BTreeSet::new();
        for c in self.host.kernel.state().blocks[&target].children.clone() {
            let p = self.prov(c);
            if p.is_empty() || !p.iter().any(|m| covered.contains(m)) {
                continue;
            }
            if p.iter().any(|m| seen.contains(m)) {
                continue;
            }
            seen.extend(p);
            children.push(c);
        }
        if children.is_empty() {
            return;
        }
        // A part that copies material the projection excludes would put excluded
        // provenance into a rendered block, which the invariant forbids.
        for c in &children {
            if self.prov(*c).iter().any(|m| self.excluded.contains(m)) {
                return;
            }
        }
        let Some(r) = self.host.kernel.block_ref(target) else { return };
        let mut parts = Vec::new();
        for c in &children {
            let child = self.host.kernel.state().blocks[c].clone();
            let tier = child.tier.saturating_add(1);
            // A copy reuses the summary of the block it copies; inventing one is a
            // refusal, not a silent replacement.
            parts.push(FrontierPart {
                sources: Vec::new(),
                children: Vec::new(),
                copy_of: Some(*c),
                summary: child.summary.clone(),
                tier,
            });
        }
        // Coverage already held by the target is redistributed by the decomposition
        // itself, into the part whose provenance contains each message; dispositions
        // that named a part by hand would claim another part's material.
        let label = format!("decompose {target:?} into {} parts", parts.len());
        let before: BTreeSet<BlockId> = self.host.kernel.state().blocks.keys().copied().collect();
        if self
            .submit(label, vec![Op::Decompose { block: r, parts }], self.carry_except(&BTreeMap::new()))
            .is_ok()
        {
            // The parts this commit allocated are the provenance cone a follow-up
            // rewrite has to damage to prove anything.
            let allocated: Vec<BlockId> = self
                .host
                .kernel
                .state()
                .blocks
                .keys()
                .filter(|id| !before.contains(*id))
                .copied()
                .collect();
            self.bump("decompose");
            if !allocated.is_empty() {
                self.decomposed = Some(allocated);
            }
        }
    }

    /// A rewrite, optionally one that must invalidate something.
    ///
    /// `must_invalidate` is used for the rewrite a decomposition forces: an
    /// identity rewrite would prove only that the two transitions can sit next to
    /// each other, not that a decomposed state is reconciled under real damage. So
    /// in that mode the rewrite moves a message a block stands on — one with a
    /// cover, whose identity the block recorded — and producing no invalidated
    /// block is a failure of the generated case, not a pass.
    fn gen_rewrite(&mut self, rng: &mut Rng, cone: Option<&[BlockId]>) -> Res<()> {
        let before = self.snapshot();
        let mut authored: Vec<Authored> = self.h.carry_all();
        if authored.is_empty() {
            return Ok(());
        }
        // With a cone, only material the new parts stand on is eligible. Damaging
        // anything else would not have to invalidate them, so asserting that it did
        // would over-claim the semantics instead of testing it.
        let cone_msgs: BTreeSet<MsgId> = match cone {
            Some(parts) => parts.iter().flat_map(|part| self.prov(*part)).collect(),
            None => BTreeSet::new(),
        };
        let eligible: Vec<usize> = (0..authored.len())
            .filter(|i| match self.h.items().get(*i) {
                Some(m) => cone.is_none() || cone_msgs.contains(&m.id),
                None => false,
            })
            .collect();
        if eligible.is_empty() {
            return Ok(());
        }
        let kind = if cone.is_some() { 1 + rng.below(3) } else { rng.below(4) };
        match kind {
            0 => {} // identity rewrite: everything survives
            1 => {
                let i = eligible[rng.below(eligible.len())];
                authored.remove(i);
            }
            2 => {
                let i = eligible[rng.below(eligible.len())];
                authored[i].content = format!("{} (edited)", authored[i].content);
            }
            _ => {
                // Two distinct messages, so the swap really moves order tokens; with
                // a single eligible message an edit is the only rewrite that changes
                // its fingerprint at all.
                let i = eligible[rng.below(eligible.len())];
                if eligible.len() == 1 {
                    authored[i].content = format!("{} (moved)", authored[i].content);
                } else {
                    let mut j = eligible[rng.below(eligible.len())];
                    while j == i {
                        j = eligible[rng.below(eligible.len())];
                    }
                    authored.swap(i, j);
                }
            }
        }
        if cone.is_none() && rng.chance(30) {
            authored.push(Authored { carry: None, content: "fresh".into(), group: None });
        }
        if self.h.rewrite(&authored).is_err() {
            return Ok(());
        }
        let rec = self.host.kernel.reconcile(&self.h);
        self.trace.push(format!("rewrite+reconcile {rec:?}"));
        self.locality(&before)?;
        self.bump("rewrite");
        if cone.is_some() {
            self.bump("rewrite-after-decompose");
            match &rec {
                Reconciliation::Reconciled { invalidated, .. } if !invalidated.is_empty() => {
                    self.bump("invalidate-after-decompose");
                }
                other => {
                    return Err(format!(
                        "a rewrite of covered material after a decomposition invalidated nothing: {other:?}"
                    ))
                }
            }
        }
        // Re-project explicitly: an unaccounted message is restated as retained; an
        // excluded message keeps its omission (reconcile preserves it by identity).
        let mut set = BTreeMap::new();
        for m in self.ids() {
            if !self.host.kernel.state().accounting.contains_key(&m) {
                let d = if self.excluded.contains(&m) {
                    Disposition::omit(m, OmitReason::PolicyBudget)
                } else {
                    Disposition::retain(m)
                };
                set.insert(m, d);
            }
        }
        self.submit("reproject".into(), vec![], self.carry_except(&set))?;
        Ok(())
    }

    // ----- the property -----

    fn establish(&mut self, m: MsgId) -> Res<()> {
        let (v0, b0) = self.projection().ok_or("projection unrenderable before establish")?;
        // affected = rendered blocks whose transitive provenance contains m
        let affected: Vec<BlockId> = b0.iter().copied().filter(|b| self.prov(*b).contains(&m)).collect();
        // model prediction (AcpFormal `entry`/`remap` on this proposal)
        let mut pv = BTreeSet::new();
        let mut pb = BTreeSet::new();
        for x in self.ids() {
            let a = self.accepted(x);
            if x == m {
                continue;
            }
            match a.cover {
                Some(c) if affected.contains(&c) => {
                    pv.insert(x); // non-retained covered messages become retained
                }
                Some(c) => {
                    pb.insert(c);
                    if a.retain {
                        pv.insert(x);
                    }
                }
                None => {
                    if a.retain {
                        pv.insert(x);
                    }
                }
            }
        }
        let index = self.h.position(m).ok_or(format!("message {m:?} is absent"))?;
        let message = self.ref_at(index).ok_or(format!("no reference for {m:?}"))?;
        let mut ops = vec![Op::Exclude { message }];
        for b in &affected {
            let r = self.host.kernel.block_ref(*b).ok_or(format!("no fresh ref for rendered block {b:?}"))?;
            ops.push(Op::Unfold { block: r });
        }
        let set = BTreeMap::from([(m, Disposition::omit(m, OmitReason::PolicyBudget))]);
        let label = format!("ESTABLISH {m:?} affected={affected:?} (visible before {} msgs, {} blocks)", v0.len(), b0.len());
        let out = self.submit(label.clone(), ops, self.carry_except(&set)).map_err(|e| format!("{label}: refused: {e}"))?;
        match out {
            AcceptOutcome::Committed { .. } => self.bump("establish-committed"),
            AcceptOutcome::NoOp => self.bump("establish-noop"),
            other => return Err(format!("{label}: unexpected outcome {other:?}")),
        }
        if !affected.is_empty() {
            self.bump("establish-with-unfolds");
        }
        if affected.len() > 1 {
            self.bump("establish-multi-unfold");
        }
        self.excluded.insert(m);
        let (v1, b1) = self.projection().ok_or(format!("{label}: projection no longer renders"))?;
        if v1 != pv {
            return Err(format!("{label}: visible set {v1:?} != predicted {pv:?}"));
        }
        if b1 != pb {
            return Err(format!("{label}: rendered blocks {b1:?} != predicted {pb:?}"));
        }
        self.check_safe().map_err(|e| format!("{label}: {e}"))
    }
}

fn run(seed: u64, steps: usize) -> Result<BTreeMap<&'static str, u64>, Failure> {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut sm = Sm::new(4 + rng.below(5));
    for _ in 0..steps {
        // A committed decomposition is always followed by a rewrite, so the interaction
        // between splitting a block and reconciling the result is exercised rather than
        // only sampled.
        if let Some(parts) = std::mem::replace(&mut sm.decomposed, None) {
            if let Err(what) = sm.gen_rewrite(&mut rng, Some(&parts)) {
                return Err(Failure { seed, what: format!("rewrite after decompose: {what}"), trace: sm.trace });
            }
            if let Err(what) = sm.check_safe() {
                return Err(Failure { seed, what: format!("preservation: {what}"), trace: sm.trace });
            }
            sm.bump("renderable-steps");
            continue;
        }
        match rng.below(100) {
            0..=7 => sm.gen_append(),
            8..=22 => sm.gen_disposition(&mut rng),
            23..=42 => sm.gen_fold(&mut rng),
            43..=58 => sm.gen_range(&mut rng),
            59..=72 => sm.gen_block_action(&mut rng),
            73..=80 => sm.gen_decompose(&mut rng),
            81..=87 => if let Err(what) = sm.gen_rewrite(&mut rng, None) {
                return Err(Failure { seed, what: format!("rewrite: {what}"), trace: sm.trace });
            },
            _ => {
                let ids = sm.ids();
                if !ids.is_empty() {
                    let m = ids[rng.below(ids.len())];
                    if let Err(what) = sm.establish(m) {
                        return Err(Failure { seed, what, trace: sm.trace });
                    }
                }
            }
        }
        if let Err(what) = sm.check_safe() {
            return Err(Failure { seed, what: format!("preservation: {what}"), trace: sm.trace });
        }
        sm.bump("renderable-steps");
    }
    Ok(sm.stats)
}

#[test]
fn excludep_is_accepted_and_matches_the_model() {
    let seeds: u64 = std::env::var("ACP_SM_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(3000);
    let steps: usize = std::env::var("ACP_SM_STEPS").ok().and_then(|s| s.parse().ok()).unwrap_or(80);
    let mut totals: BTreeMap<&'static str, u64> = BTreeMap::new();
    let mut failures = vec![];
    for seed in 0..seeds {
        match run(seed, steps) {
            Ok(stats) => {
                for (k, v) in stats {
                    *totals.entry(k).or_default() += v;
                }
            }
            Err(f) => failures.push(f),
        }
    }
    println!("SM seeds={seeds} steps={steps} totals={totals:?}");
    if seeds >= 3000 && steps >= 80 {
        for key in [
            "renderable-steps",
            "establish-committed",
            "establish-noop",
            "establish-with-unfolds",
            "establish-multi-unfold",
            "decompose",
            "rewrite",
            "rewrite-after-decompose",
            "invalidate-after-decompose",
        ] {
            assert!(totals.get(key).copied().unwrap_or(0) > 0, "missing generated coverage: {key}");
        }
    }
    if let Some(f) = failures.first() {
        println!("SM failures={} first seed={} what={}", failures.len(), f.seed, f.what);
        for line in f.trace.iter().rev().take(15).collect::<Vec<_>>().into_iter().rev() {
            println!("  {line}");
        }
        let mut kinds: BTreeMap<String, u64> = BTreeMap::new();
        for f in &failures {
            let k: String = f.what.split(':').skip(1).take(2).collect::<Vec<_>>().join(":");
            *kinds.entry(k.chars().take(120).collect()).or_default() += 1;
        }
        for (k, n) in kinds {
            println!("  kind x{n}: {k}");
        }
        panic!("{} counterexample(s)", failures.len());
    }
}

// ---------------------------------------------------------------------------
// the boundary the exclusion invariant does not cross
// ---------------------------------------------------------------------------

#[test]
fn a_summary_that_quotes_an_excluded_body_is_accepted_as_untrusted_text() {
    // Discriminates the boundary rather than leaving it implied. The kernel's
    // exclusion obligation is structural (`docs/kernel-v2-contract.md` D9 and the
    // rejection table in §2): an excluded message must not render verbatim, and no
    // rendered block may name it in its transitive provenance. Summary text is
    // host/model-authored data (`docs/contract.md` §2), so a fold whose summary
    // quotes the body of a message the fold does not cover is accepted and rendered
    // as text the kernel cannot vouch for. Scanning summaries for excluded
    // substrings would pass every assertion below only by claiming a guarantee the
    // kernel never makes — and would fail closed on the one thing it does promise,
    // which is structure.
    let mut sm = Sm::new(6);
    let refs = vec![sm.ref_at(0).expect("a reference to message 1"), sm.ref_at(1).expect("a reference to message 2")];
    let quoted = sm.h.get(MsgId(5)).expect("message 5").content.clone();
    let summary = format!("the thread settled it: {quoted}");
    let set = BTreeMap::from([
        (MsgId(1), Disposition::cover(MsgId(1), 0)),
        (MsgId(2), Disposition::cover(MsgId(2), 0)),
    ]);
    let dispositions = sm.carry_except(&set);
    let op = Op::Fold { sources: refs, children: vec![], summary: summary.clone(), tier: 1 };
    let label = "fold whose summary quotes message 5".to_string();
    let outcome = sm.submit(label, vec![op], dispositions).expect("the kernel accepts a summary that quotes other text");
    assert!(matches!(outcome, AcceptOutcome::Committed { .. }), "fold outcome: {outcome:?}");
    let blocks = sm.active_blocks();
    assert_eq!(blocks.len(), 1, "the fold should have made exactly one block: {blocks:?}");
    let block = blocks[0];

    // The quote is text, not provenance: the block does not stand on message 5.
    assert!(!sm.prov(block).contains(&MsgId(5)), "the summary quote must not become provenance");

    sm.establish(MsgId(5)).expect("excluding a message outside the fold's provenance is accepted");
    assert!(sm.excluded.contains(&MsgId(5)));

    let rendered = sm.host.kernel.render(&sm.h).expect("the projection renders after the exclusion");
    let mut summaries = Vec::new();
    for item in &rendered {
        match item {
            Rendered::Message { msg, .. } => {
                assert_ne!(*msg, MsgId(5), "an excluded message must never render verbatim")
            }
            Rendered::Summary { summary: text, .. } => summaries.push(text.clone()),
        }
    }
    assert_eq!(
        summaries,
        vec![summary],
        "the summary keeps the quoted body; the kernel renders it as model-authored text, not certified content"
    );
    sm.check_safe().expect("the structural exclusion invariant still holds with the quote rendered");
}
