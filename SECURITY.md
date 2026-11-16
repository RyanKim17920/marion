# Security policy

## Reporting a vulnerability

Report it privately through GitHub's private vulnerability reporting: open
https://github.com/RyanKim17920/marion/security/advisories/new (the "Report a vulnerability"
button on the repository's Security tab). Do not open a public issue for it. Include the marion
version (`marion --version`), your OS, the harness involved, and the steps to reproduce.

## Scope

marion launches other agent CLIs as child nodes, holds a local unix socket for the supervisor,
passes your environment and logins to the harnesses it starts, and limits what each child may do.
In scope: a node or a repository gaining authority it should not have (acting as the operator on
the socket, starting a wider child, escaping marion's sandbox, running a command without consent),
a secret reaching argv, a log, an export or another user, and marion's own state files being
readable or writable by others. Bugs in a harness itself belong with that harness's project.

## What to expect

You will get a reply on the advisory. A confirmed issue is fixed on `main`, released, and
published as a GitHub security advisory, with credit if you want it.
