# Security policy

## Supported versions

Only the latest published release of `graphql-turbo` receives fixes.

## Reporting a vulnerability

Please do not open a public issue for security problems. Report privately
through GitHub at <https://github.com/scryer-media/graphql-turbo/security/advisories/new>
(the Security tab, "Report a vulnerability"). You will get an acknowledgement
within a few days, and a fix ships as a new release, credited to you unless you
ask otherwise.

## What counts

A GraphQL server's attack surface is the request: the query text, its variables,
uploaded files and WebSocket messages are all chosen by whoever sends them.
Reports of panics, hangs, stack overflows or unbounded memory use on a crafted
request are security reports and are handled as such. So is a guard, a
visibility rule or a depth or complexity limit that a request can get around.
Include the schema and the request if you can.

With `LimitMode::SafeMax` a request that takes long, or uses much memory within
those limits, is not a security report. One that panics, overflows the stack, never
ends, or makes the process run out of memory by itself still is, and so is a request
that changes its own mode.

This library is a hard fork of
[async-graphql](https://github.com/async-graphql/async-graphql) and is not kept
in step with it. A bug that exists there too is still fixed and released here; we
do not hold a fix for it, and we do not disclose on its behalf.
