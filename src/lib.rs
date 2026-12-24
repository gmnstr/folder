//! Minimal executable ACP transactional state machine prototype.
//!
//! Scope: transaction *metadata* and a reversible projection over it — history
//! epochs, presented-view identity, reference validation, rewrite reconciliation,
//! host/kernel binding, and the fold/restore/refold/unfold lifecycle. Compression
//! policy, budgeting, tiers and retrieval are downstream modules in this crate;
//! there is no wire adapter and no general ACP claim.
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
//! * The durability model is an append-only log of payload/commit record pairs
//!   with an atomic commit gate. [`journal`] is the in-memory form; [`store`] is the
//!   file-backed one — journal file, canonical state codec, external rollback
//!   floor — and models fsync and rename ordering too. Writers take an advisory
//!   `flock` sidecar lock: same host and mount only, and it does not fence a writer
//!   that opens the journal path directly. Outside the lock the one-writer,
//!   one-filesystem rule still governs.

pub mod budget;
pub mod discovery;
pub mod economic;
pub mod history;
pub mod identity;
pub mod journal;
pub mod kernel;
pub mod policy;
pub mod reestablish;
pub mod retrieval;
pub mod rollout;
pub mod selection;
pub mod settings;
pub mod store;
pub mod tiers;

macro_rules! opaque_id {
    ($($name:ident),* $(,)?) => {
        $(
            #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
            pub struct $name(pub u64);

            impl $name {
                /// One past this id, when the space has one left. Callers that can
                /// report a refusal use this: an identifier is a capability name, so
                /// exhaustion must not be answered with a wrapped one.
                pub fn checked_next(self) -> Option<$name> {
                    self.0.checked_add(1).map($name)
                }

                /// One past this id, panicking at the end of the space.
                ///
                /// This does not wrap in release the way the `+ 1` did: a wrapped id
                /// is a name the crate has already handed out, and reissuing it would
                /// revive whatever the earlier holder was allowed to do.
                pub fn next(self) -> $name {
                    self.checked_next().expect("identifier space exhausted")
                }
            }
        )*
    };
}

/// Identities a host supplies and the crate never derives. There is deliberately
/// no `next()`: an incarnation is not a counter and a store is not a sequence. A
/// host that cannot supply entropy cannot recover safely, and the crate will not
/// invent a value that looks like a fresh identity.
macro_rules! host_identity {
    ($($name:ident),* $(,)?) => {
        $(
            #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
            pub struct $name(pub u128);

            impl $name {
                pub fn new(v: u128) -> $name {
                    $name(v)
                }
            }

            impl std::fmt::Debug for $name {
                fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    write!(f, "{}({:032x})", stringify!($name), self.0)
                }
            }
        )*
    };
}

opaque_id!(Epoch, HistoryRev, KernelRev, CommitRev, MsgId, Seq, ViewId, BlockId, ProposalId, GroupId);

// The host namespace a capability belongs to (references never cross stores) and
// the identity of one host lifetime (never derived, never reused). Both are opaque
// 128-bit tags with hex debug output.
host_identity!(StoreId, Incarnation);

/// A durable position with an external floor. Monotone, unlike an incarnation,
/// and advanced by the host only after a commit is durable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RollbackSeq(pub u64);
