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
        ("a gap in the first epoch", 1, 2, 3, vec![item(2)]),
        ("a move in the first epoch", 1, 2, 3, vec![item(2), item(1)]),
    ];
    for (case, epoch, rev, next_id, items) in cases {
        let restored = History::restore(Epoch(epoch), HistoryRev(rev), next_id, items);
        assert!(matches!(restored, Err(HistoryError::Unrestorable(_))), "{case}: {restored:?}");
    }
}
