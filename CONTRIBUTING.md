# Contributing to folder

## Discuss first

Open an issue before you open a pull request. Describe the problem, the
change you have in mind, and which part of the codebase it touches. A short
discussion first saves work on both sides, especially for changes to the
kernel contract or to identity and recovery rules.

## What a change needs

- **Tests that fail without the change.** A test that passes before and
  after the change does not show that the change does anything. Do not
  weaken or delete an existing test to make a change pass.
- **No new dependencies.** The kernel crate, `folder-core`, has no
  dependencies. Keep it that way.
- **No economic or budget numbers in the kernel.** Thresholds, budgets and target sizes
  belong to the host. The kernel has a few structural defaults, listed in
  `docs/api.md` under "Default numbers"; do not add a `Default` that carries a policy
  figure, and say in the pull request why any new kernel constant is needed.
- **Doc comments that say why.** Explain the reason for a rule, not just
  what the code does.

## Running the tests

From the repository root:

```sh
cargo test
```

This runs the unit tests in `src/`, the integration tests in `tests/` and the doctests.
`docs/verification.md` describes the full run, `./verify.sh`, and the container settings
it needs.

## Licence

folder is licensed under Apache-2.0. By submitting a contribution, you agree
that it is licensed under Apache-2.0 as well.
