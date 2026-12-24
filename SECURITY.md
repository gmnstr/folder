# Security policy

## Supported versions

Only the latest 0.1.x release receives security fixes.

## Reporting a vulnerability

Do not open a public issue for a security problem. Report it privately
through GitHub's private vulnerability reporting on this repository:
open the Security tab, then choose "Report a vulnerability".

Include:

- the commit or version you tested,
- the steps that reproduce the problem,
- what you expected and what happened.

## What counts

Reports are in scope when they show any of the following:

- A commit that loses source material, or attributes source material to
  the wrong message, block or session.
- Recovery that accepts a damaged store and returns it as valid.
- Path handling that reads or writes outside the store location, or
  accepts a path that should be rejected.

Reports about behaviour that is documented as a limit, such as
power-loss behaviour that the roadmap says has not been verified, are
welcome as issues, not as security reports.
