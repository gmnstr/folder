# Contributing to folder

## Discuss first

Open an issue before you open a pull request. Describe the problem, the
change you have in mind, and which part of the roadmap it touches. A short
discussion first saves work on both sides, especially for changes to the
kernel contract or to identity and recovery rules.

## What a change needs

- **Tests that fail without the change.** A test that passes before and
  after the change does not show that the change does anything. Do not
  weaken or delete an existing test to make a change pass.
- **No new dependencies.** The kernel crate, `folder-core`, has no
  dependencies. Keep it that way.
- **No default policy numbers in the kernel.** Thresholds, budgets and
  target sizes belong to the host or to a policy, not to the kernel.
- **Doc comments that say why.** Explain the reason for a rule, not just
  what the code does.

## Running the tests

From the repository root:

```sh
cargo test
```

This runs the unit and integration tests in `tests/`.

## Licence

folder is licensed under Apache-2.0. By submitting a contribution, you agree
that it is licensed under Apache-2.0 as well.
