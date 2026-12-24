//! A history restored from recorded facts is the history those facts describe.

use folder_core::history::{Authored, History, HistoryError};
use folder_core::{Epoch, GroupId, HistoryRev, MsgId};

fn facts(h: &History) -> Vec<(MsgId, String, Option<GroupId>)> {
    h.items().iter().map(|m| (m.id, m.content.clone(), m.group)).collect()
}

#[test]
fn restores_what_appends_and_rewrites_made() {
    let mut h = History::new();
    h.append("one");
    h.append_grouped(vec![("two".into(), Some(GroupId(1))), ("three".into(), Some(GroupId(1)))]).expect("group");
    assert_eq!(History::restore(h.epoch(), h.rev(), 4, facts(&h)), Ok(h.clone()));
    // The newest message is dropped, one is added, and that one is dropped too.
    let mut authored: Vec<Authored> = h.items()[..2].iter().rev().map(Authored::carry).collect();
    authored.push(Authored { carry: None, content: "four".into(), group: None });
    h.rewrite(&authored).expect("rewrite");
    h.rewrite(&h.items()[..2].iter().map(Authored::carry).collect::<Vec<_>>()).expect("rewrite");
    let mut restored = History::restore(h.epoch(), h.rev(), 5, facts(&h)).expect("restored");
    assert_eq!(restored, h);
    assert_eq!(restored.append("five"), MsgId(5), "a spent identity is not given out again");
}

/// Every history a few steps lead to is restored, and with one rewrite nothing else is.
#[test]
fn restores_exactly_what_one_rewrite_can_leave() {
    use std::collections::BTreeSet;
    // Every order of every subset of 1..=n.
    fn arrangements(n: u64) -> Vec<Vec<u64>> {
        let mut all = vec![vec![]];
        let mut from = 0;
        while from < all.len() {
            let base: Vec<u64> = all[from].clone();
            for id in (1..=n).filter(|id| !base.contains(id)) {
                all.push(base.iter().copied().chain([id]).collect());
            }
            from += 1;
        }
        all
    }
    const MOST: u64 = 4;
    let mut reachable: BTreeSet<(u64, u64, Vec<u64>)> = BTreeSet::new();
    for before in 0..=MOST {
        for kept in arrangements(before) {
            for fresh in 0..=MOST - before {
                // Which places of the rewritten order hold the fresh messages.
                let places = kept.len() as u64 + fresh;
                for mask in (0..1u64 << places).filter(|mask| u64::from(mask.count_ones()) == fresh) {
                    for after in 0..=MOST - before - fresh {
                        let mut h = History::new();
                        for _ in 0..before {
                            h.append("x");
                        }
                        let mut carried = kept.iter();
                        let authored: Vec<Authored> = (0..places)
                            .map(|at| Authored {
                                carry: if mask >> at & 1 == 1 { None } else { carried.next().map(|id| MsgId(*id)) },
                                content: "x".into(),
                                group: None,
                            })
                            .collect();
                        h.rewrite(&authored).expect("rewrite");
                        for _ in 0..after {
                            h.append("x");
                        }
                        let next_id = before + fresh + after + 1;
                        assert_eq!(History::restore(h.epoch(), h.rev(), next_id, facts(&h)), Ok(h.clone()));
                        reachable.insert((h.rev().0, next_id, h.items().iter().map(|m| m.id.0).collect()));
                    }
                }
            }
        }
    }
    for minted in 0..=MOST {
        for ids in arrangements(minted) {
            for rev in 0..=MOST + 2 {
                let items = ids.iter().map(|id| (MsgId(*id), "x".to_string(), None)).collect();
                let restored = History::restore(Epoch(2), HistoryRev(rev), minted + 1, items);
                let expected = reachable.contains(&(rev, minted + 1, ids.clone()));
                assert_eq!(restored.is_ok(), expected, "revision {rev}, {minted} identities, {ids:?}");
            }
        }
    }
}

#[test]
fn refuses_facts_no_history_leads_to() {
    let item = |id: u64| (MsgId(id), format!("message {id}"), None);
    let cases = [
        ("no epoch", 0, 0, 1, vec![]),
        ("no identity", 1, 0, 0, vec![]),
        ("a revision too low", 3, 1, 3, vec![item(1)]),
        ("a revision too high", 2, 4, 3, vec![item(1)]),
        ("an identity never given out", 2, 3, 3, vec![item(3)]),
        ("identity 0", 2, 3, 3, vec![item(0)]),
        ("an identity twice", 2, 3, 3, vec![item(1), item(1)]),
        ("messages of the one rewrite out of order", 2, 1, 3, vec![item(2), item(1)]),
        ("messages of the one rewrite dropped", 2, 1, 3, vec![]),
        ("a gap in the first epoch", 1, 2, 3, vec![item(2)]),
        ("a move in the first epoch", 1, 2, 3, vec![item(2), item(1)]),
    ];
    for (case, epoch, rev, next_id, items) in cases {
        let restored = History::restore(Epoch(epoch), HistoryRev(rev), next_id, items);
        assert!(matches!(restored, Err(HistoryError::Unrestorable(_))), "{case}: {restored:?}");
    }
}

/// The counters end instead of starting over, and what was there stays as it was.
#[test]
fn a_spent_identity_space_ends_before_anything_changes() {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    // The first rewrite may have given every identity out, and the second dropped them.
    let full = |next_id: u64| History::restore(Epoch(3), HistoryRev(2), next_id, vec![]).expect("restored");
    let fresh = || Authored { carry: None, content: "x".into(), group: None };
    type Step = (&'static str, u64, Box<dyn Fn(&mut History)>);
    let steps: Vec<Step> = vec![
        ("append", 1, Box::new(|h| {
            h.append("x");
        })),
        ("append a group", 2, Box::new(|h| drop(h.append_grouped(vec![("x".into(), Some(GroupId(1))), ("y".into(), Some(GroupId(1)))])))),
        ("rewrite", 2, Box::new(move |h| drop(h.rewrite(&[fresh(), fresh()])))),
    ];
    for (case, mints, step) in steps {
        let mut last = full(u64::MAX - mints);
        step(&mut last);
        assert_eq!(last.items().last().map(|m| m.id), Some(MsgId(u64::MAX - 1)), "{case}: the last ones are given out");
        let mut h = full(u64::MAX - mints + 1);
        let before = h.clone();
        assert!(catch_unwind(AssertUnwindSafe(|| step(&mut h))).is_err(), "{case}: there is none left");
        assert_eq!(h, before, "{case}: nothing changed");
    }
}

/// Within an epoch the revision and the messages advance together, so a history that states one
/// without the other is not a continuation of what the kernel is bound to.
#[test]
fn a_binding_refuses_a_revision_that_does_not_match_its_messages() {
    use folder_core::kernel::{BindError, Kernel};
    let mut h = History::new();
    h.append("one");
    let mut authored = h.carry_all();
    authored.push(Authored { carry: None, content: "two".into(), group: None });
    h.rewrite(&authored).expect("rewrite");
    let kernel = Kernel::new(&h);
    assert_eq!(kernel.check_binding(&h), Ok(()));
    let mut grown = h.clone();
    grown.append("three");
    assert_eq!(kernel.check_binding(&grown), Ok(()));
    for (history, rev, next_id) in [(&h, 3, 3), (&grown, 2, 4), (&grown, 4, 4)] {
        let stated = History::restore(Epoch(2), HistoryRev(rev), next_id, facts(history)).expect("possible on its own");
        let checked = kernel.check_binding(&stated);
        assert!(matches!(checked, Err(BindError::RevisionDiverged { .. })), "revision {rev}: {checked:?}");
    }
}
