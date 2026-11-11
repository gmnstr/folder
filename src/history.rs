//! Authoritative host history: immutable message identities, positional order
//! tokens, append revisions and explicit rewrites (new epoch).

use std::collections::BTreeSet;

use crate::{Epoch, GroupId, HistoryRev, MsgId, Seq};

/// One authoritative history item. `id` is immutable identity, `seq` is the
/// order token (1-based position) and `content` is the source material.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub id: MsgId,
    pub seq: Seq,
    pub content: String,
    /// Host-declared indivisible group (multipart message, tool exchange, ...).
    pub group: Option<GroupId>,
}

impl Message {
    /// Compatibility-style display spelling. Presentation only: no reference in
    /// this prototype is ever resolved from a display string.
    pub fn display(&self) -> String {
        format!("m{:05}", self.seq.0)
    }
}

/// One authored item of a rewrite. `carry` names the existing identity the host
/// claims to preserve; `None` asks the kernel for a fresh identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authored {
    pub carry: Option<MsgId>,
    pub content: String,
    pub group: Option<GroupId>,
}

impl Authored {
    pub fn carry(m: &Message) -> Authored {
        Authored { carry: Some(m.id), content: m.content.clone(), group: m.group }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryError {
    UnknownCarry(MsgId),
    DuplicateCarry(MsgId),
}

/// A group is complete when appended; extending it would silently invalidate
/// every dependent reference, so the host must declare a rewrite instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupError {
    GroupExtended(GroupId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct History {
    epoch: Epoch,
    rev: HistoryRev,
    items: Vec<Message>,
    next_id: u64,
}

impl Default for History {
    fn default() -> Self {
        History::new()
    }
}

impl History {
    pub fn new() -> History {
        History { epoch: Epoch(1), rev: HistoryRev(0), items: Vec::new(), next_id: 1 }
    }

    pub fn epoch(&self) -> Epoch {
        self.epoch
    }

    pub fn rev(&self) -> HistoryRev {
        self.rev
    }

    pub fn items(&self) -> &[Message] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get(&self, id: MsgId) -> Option<&Message> {
        self.items.iter().find(|m| m.id == id)
    }

    pub fn at(&self, index: usize) -> Option<&Message> {
        self.items.get(index)
    }

    pub fn position(&self, id: MsgId) -> Option<usize> {
        self.items.iter().position(|m| m.id == id)
    }

    pub fn members(&self, group: GroupId) -> Vec<&Message> {
        self.items.iter().filter(|m| m.group == Some(group)).collect()
    }

    /// Append: advances the history revision; existing identities, content and
    /// order tokens are untouched. The revision advances through `HistoryRev::next`,
    /// which panics (`identifier space exhausted`) once the space is spent instead
    /// of wrapping — a wrapped revision would name a history state this one has
    /// already been. The panic lands after the message is in place, and nothing
    /// catches it.
    pub fn append(&mut self, content: impl Into<String>) -> MsgId {
        self.push_item(content.into(), None)
    }

    /// Append one or more items atomically. A group is immutable once appended:
    /// a batch may create a new group and fill it, but it may not extend a group
    /// that already exists in history. A host that only learns a group's full
    /// membership later must declare a rewrite (new epoch), where dependent state
    /// is explicitly reconciled instead of silently re-bound.
    pub fn append_grouped(&mut self, batch: Vec<(String, Option<GroupId>)>) -> Result<Vec<MsgId>, GroupError> {
        if batch.is_empty() {
            return Ok(Vec::new());
        }
        for (_, group) in &batch {
            if let Some(g) = group {
                if self.items.iter().any(|m| m.group == Some(*g)) {
                    return Err(GroupError::GroupExtended(*g));
                }
            }
        }
        Ok(batch.into_iter().map(|(content, group)| self.push_item(content, group)).collect())
    }

    fn push_item(&mut self, content: String, group: Option<GroupId>) -> MsgId {
        let id = MsgId(self.next_id);
        self.next_id += 1;
        let seq = Seq(self.items.len() as u64 + 1);
        self.items.push(Message { id, seq, content, group });
        self.rev = self.rev.next();
        id
    }

    /// Host-defect simulation, used only by tests: extend an already published
    /// group by appending to it directly, bypassing the immutability rule. The
    /// kernel must detect this from its own binding, not trust the host.
    #[doc(hidden)]
    pub fn inject_host_group_extension(&mut self, group: GroupId, content: &str) -> MsgId {
        self.push_item(content.to_string(), Some(group))
    }

    /// Explicit rewrite: opens a new epoch and advances the history revision.
    ///
    /// Order tokens are reassigned from the authored order, so a moved message
    /// is observably reordered even when its identity and content survive.
    ///
    /// Both counters advance through `Epoch::next` and `HistoryRev::next`, which
    /// panic (`identifier space exhausted`) at the end of the space instead of
    /// wrapping; the panic lands after the rewritten items are in place, and
    /// nothing catches it.
    pub fn rewrite(&mut self, authored: &[Authored]) -> Result<(), HistoryError> {
        let mut seen: BTreeSet<MsgId> = BTreeSet::new();
        let mut next_id = self.next_id;
        let mut items = Vec::with_capacity(authored.len());
        for (index, a) in authored.iter().enumerate() {
            let id = match a.carry {
                Some(id) => {
                    if self.get(id).is_none() {
                        return Err(HistoryError::UnknownCarry(id));
                    }
                    if !seen.insert(id) {
                        return Err(HistoryError::DuplicateCarry(id));
                    }
                    id
                }
                None => {
                    let id = MsgId(next_id);
                    next_id += 1;
                    id
                }
            };
            items.push(Message { id, seq: Seq(index as u64 + 1), content: a.content.clone(), group: a.group });
        }
        self.items = items;
        self.next_id = next_id;
        self.epoch = self.epoch.next();
        self.rev = self.rev.next();
        Ok(())
    }

    /// Authored rewrite that preserves every current identity and content in
    /// place. Still a rewrite: it opens a new epoch.
    pub fn carry_all(&self) -> Vec<Authored> {
        self.items.iter().map(Authored::carry).collect()
    }

    /// Host-defect simulation, used only by tests: change content behind an
    /// unchanged identity *without* declaring a rewrite. A conforming host never
    /// does this; the kernel must detect it rather than trust identity.
    #[doc(hidden)]
    pub fn inject_host_content_deviation(&mut self, id: MsgId, content: &str) -> bool {
        match self.items.iter_mut().find(|m| m.id == id) {
            Some(m) => {
                m.content = content.to_string();
                true
            }
            None => false,
        }
    }
}
