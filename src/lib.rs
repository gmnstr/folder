//! Minimal executable ACP transactional state machine prototype.
//!
//! Scope: transaction *metadata* only — history epochs, presented-view identity,
//! reference validation, rewrite reconciliation and host/kernel binding. There
//! is no compression behaviour, no wire adapter and no general ACP claim.
//!
//! Declared model (see README for the full list of limits):
//!
//! * History is authoritative and immutable within an epoch. Appends extend it;
//!   a rewrite opens a new epoch and reassigns order tokens.
//! * A reference binds `(epoch, view, identity, order token, content)`; a display
//!   spelling such as `m00001` is never a reference, because view-local display
//!   slots collide across projections and across epochs.
//! * Preparation is pure. Acceptance revalidates the exact candidate against the
//!   history and revisions it claims, and commits at most once.
//! * The durability model is an in-memory append-only log of payload/commit
//!   record pairs with an atomic commit gate. It does not model fsync, rename
//!   ordering, real power loss or cross-process fencing.

pub mod history;
pub mod journal;
pub mod kernel;

macro_rules! opaque_id {
    ($($name:ident),* $(,)?) => {
        $(
            #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
            pub struct $name(pub u64);

            impl $name {
                pub fn next(self) -> $name {
                    $name(self.0 + 1)
                }
            }
        )*
    };
}

opaque_id!(Epoch, HistoryRev, KernelRev, CommitRev, MsgId, Seq, ViewId, BlockId, ProposalId, GroupId);

// Store identity is *not* positional: it is supplied by the host at bootstrap and
// persisted with the durable records, so recovery can tell "another store" from
// "stale" by comparison instead of by luck (`docs/store-identity-and-view-fencing.md`).
opaque_id!(StoreId, Incarnation);
