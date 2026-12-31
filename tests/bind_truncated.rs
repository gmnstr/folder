//! `BindError::Truncated`: a kernel bound to a history of N messages must refuse a
//! history that has lost its tail, report both lengths exactly, leave its accepted
//! state alone, and keep working with the full history.
//!
//! The refusal is the append-safety question the binding exists to answer. A
//! shorter history with the same epoch is a different transcript than the one the
//! kernel accepted, so every read and every mutation that names it must stop before
//! it renders or accepts anything.

use folder_core::history::History;
use folder_core::kernel::{BindError, Kernel, ViewError};

/// A history of `n` messages, identities 1..=n, same epoch as a fresh history.
fn hist(n: usize) -> History {
    let mut h = History::new();
    for i in 0..n {
        h.append(format!("message {}", i + 1));
    }
    h
}

#[test]
fn a_lost_tail_of_one_message_is_refused_with_exact_lengths() {
    let full = hist(4);
    let mut kernel = Kernel::new(&full);
    let shorter = hist(3);

    let expected = BindError::Truncated { kernel_len: 4, history_len: 3 };
    assert_eq!(kernel.check_binding(&shorter), Err(expected.clone()));

    // The mutating path names the same refusal and must not move.
    let before = kernel.state().clone();
    assert_eq!(kernel.issue_view(&shorter), Err(ViewError::Bind(expected)));
    assert_eq!(kernel.state(), &before, "a refused history changes nothing accepted");

    // The full history still binds and still issues a view.
    assert_eq!(kernel.check_binding(&full), Ok(()));
    assert!(kernel.issue_view(&full).is_ok(), "the full history keeps working");
}

#[test]
fn an_empty_history_is_refused_as_a_truncation_of_the_whole_binding() {
    let full = hist(4);
    let mut kernel = Kernel::new(&full);
    let empty = History::new();

    let expected = BindError::Truncated { kernel_len: 4, history_len: 0 };
    assert_eq!(kernel.check_binding(&empty), Err(expected.clone()));

    let before = kernel.state().clone();
    assert_eq!(kernel.issue_view(&empty), Err(ViewError::Bind(expected)));
    assert_eq!(kernel.state(), &before, "an empty history changes nothing accepted");

    assert_eq!(kernel.check_binding(&full), Ok(()));
    assert!(kernel.issue_view(&full).is_ok(), "the full history keeps working");
}
