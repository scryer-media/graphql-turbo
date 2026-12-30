# Repository instructions

Bind every change + review, agent or human. Terse on purpose. Maintainer = the human who owns this repository.

## What this is

- `graphql-turbo`: GraphQL server library for Rust. Hard fork of [async-graphql](https://github.com/async-graphql/async-graphql) at commit `82cd1f15` (8.0.0-rc.5), with the work of the [yaaytravel/async-graphql](https://github.com/yaaytravel/async-graphql) fork. `MIT OR Apache-2.0`.
- Not rebased onto async-graphql; nothing sent back. History kept: `git log` + `git blame` name the original authors.
- Goals, in order: consumer compile time, run-time speed, maintenance.
- Every change is ours to make. No upstream diff to confine. Change what the work needs, where it lives.

## Layout

- Root = `graphql-turbo` crate. `value/`, `parser/`: crates it is built from. `codegen/`: macro generator as a library. `derive/`: the proc-macro wrapper around it.
- `integrations/`: axum, actix-web. No others.
- `extras/`: optional extensions. `docs/`: the book, English + Chinese; `docs/book-tests` compiles its examples.
- `xtask/`: repository tasks, CI steps, release. `benches/compile-schema`: what `cargo xtask compile-bench` builds; own workspace, generated from `xtask/src/compile_bench/schema.rs`. `benches/compile-server`: a program that serves that schema, for `ir-report --binary`; own workspace.
- Generated file: never edited by hand; the test or task that owns it rewrites it.

## Task execution

- Carry a request through edits, focused checks, handoff. Decide routine, reversible choices from repository evidence.
- Ask only when the answer changes correctness or authorization. Keep doing independent work meanwhile.
- Change only assigned files + regions. Preserve concurrent work. Unrelated failing check = evidence to report, not licence to rewrite.
- Handoff: changed scope, checks run, checks deferred, measurements, every break for a consumer, blockers.

## Compatibility

- Before a release line exists: breaking changes are expected. Do the complete change. No shim, alias, deprecated twin or "kept for compatibility" path. List every break in `CHANGELOG.md`, in the terms a consumer must act on.
- After a version is published: its API is kept within that major. Deprecate, never repurpose.
- GraphQL results follow the [specification](https://spec.graphql.org/). Library and specification differ: library is wrong.
- An optional feature never changes the result of a query. Both JSON engines read + write the same; a difference is a defect.

## Compile time

The reason this fork exists. A consumer defining a schema must build fast on a small CI machine. Every change + review.

- **Schema as data, code as shims.** Per GraphQL type the consumer compiles one `static` descriptor and one small shim per field that calls user code. Nothing else.
- **Constants are data.** What differs between types only by constants (names, flags, nullability, list depth) lives in the descriptor, read by one library function. A per-type function exists only to call user code.
- **No generic code per consumer type** in the library, except true leaf conversions (scalars). Dispatch, argument decoding, guards, complexity, errors, introspection: non-generic, in the core, over tables.
- **Nothing in a generic item depends on a parameter it does not use.** Hoist it out: functions, closures, `async` blocks, nested types, constants.
- **Small bodies.** No generated function holds code for every field of a type. No large `async` body with a future per field.
- **Futures.** None for a synchronous field. One boxed future per async field at most, boxed at the erasure boundary. No pass-through `async` wrapper; return the inner future. No nested generated `async` blocks.
- **Expansion is deterministic + local.** Stable order, no counters or random idents, spans from the user's tokens. Descriptors refer to each other by `&'static`, never inline another type's contents. Editing one resolver changes one shim; a test proves it.
- **Macro output has no waste.** No duplicate `where` bound, repeated import or repeated helper call.
- **Compile-time errors stay compile-time.** Erasure never turns a type error into a run-time one.
- **A dependency costs every consumer a build.** Prefer none. One only some consumers need is optional, off by default. One `syn`. A proc-macro crate used a handful of times in our crates is replaced by hand-written code.
- **Claims come with numbers.** `cargo xtask compile-bench` before + after, `--json` each, `compare` for the difference. Sizes first (LLVM IR lines, functions, rlib, units, expanded bytes per macro): load does not move them. Times second: same machine, back to back, `--runs 3` or more, load averages given. `ir-report` says where IR comes from; `passes` says where rustc's time goes.
- Benchmark schema changed (`cargo xtask compile-bench generate`, commit both): numbers before and after cannot be compared.

## Run time

- Plan once, execute the plan. One indirect call per field, through the plan node. No central `match` on field kind. Scalar writing inlined inside the library.
- Responses are written straight to JSON text. No value tree built to serialize.
- No allocation, clone or lookup per field that one per request or per type would answer.
- Compile-time change that touches execution: run the run-time benches before + after and report both.
- Instructions per request: `cargo xtask run-bench`, which has a column for default codegen units (what consumers get) and one for a single unit. Report both columns.
- Optimisation keeps behaviour: same result, order, errors. Proven with explicit expectations, not by comparing against the old code.

## Requests are hostile

Query, variables, upload, WebSocket message: chosen by whoever sends them.

- No request panics, hangs, overflows the stack, or reserves memory by a number it states. One that does = security bug, gets a regression test.
- Bound before parse: size, nesting, item count. Limits enforced in the one pass, not by a second walk.
- Every check over a document is linear. Fragment results remembered; no walk repeated per spread.
- Guards, visibility, limits: one central path. A test per field kind proves a failing guard stops the resolver.
- Errors never carry input: no body, excerpt or value. Kind, line, column only.
- Memory follows use: a limit is a ceiling, not a reservation. Buffers kept between requests are bounded and shrink.

## `unsafe`, SIMD, intrinsics

- `unsafe` denied per crate; allowed only in a named module: today `escape` in the value crate, `registry::static_desc`, `http::multipart_scan`, `context::shared` and `resolver_utils::{layout, method, pinned, sent}` in the root crate. New module: say why, add it here.
- Every block: `SAFETY:` comment saying why it is sound.
- Safe erasure first. `unsafe` erasure only with a measured gain, reported separately. Lifetimes + `Send` stay in shim signatures. Tables are unforgeable: no public constructor that can build an unsound one. Miri in CI for any `unsafe` erasure.
- SIMD welcome on a hot path the change names. `core::arch` only.
- Each kernel has:
  - a scalar reference doing the same;
  - run-time detection, cached, of the exact features used, unless the target guarantees them;
  - a test equal to the reference over: empty, shorter than a vector, straddling vector + chunk edges, every byte needing handling, and every length 0..=200 for masked forms.
- Tiers: NEON; SSE2 baseline, AVX2. No AVX-512: measured, does not beat the tier below.
- Every x86 kernel compiles under `--target x86_64-apple-darwin`. CI runs the AVX2 tier; a runner without it is reported loudly, never skipped in silence.
- A kernel is kept only if it beats the alternative in a measurement. Not measured on its hardware: say so.

## Typed, never stringly

- Status, kind, state, mode, cause: closed enum, exhaustive `match`, no `_` arm hiding new variants. Never a string compared, searched or parsed.
- Errors: enum variant per cause, typed across crates. No cause in `detail: String` or `to_string()` before the edge. Decide on variant, never message text.
- Error codes sent to clients (`extensions`): one enum, one conversion each way.
- Violation in code you write = defect. Legacy = finding: report `file:line` + the typed form; do not fix out of scope unasked.

## Reliability

- No panics in library code: no `unwrap`, `expect`, `panic!`, unchecked index or arithmetic on request values outside tests. Typed error returned, never swallowed.
- Concurrency owned + bounded: every channel has a bound; every spawned task an owner; a refused or dropped task ends its waiters with an error, never a hang. State cancel-safety for anything raced.
- Every cache: size bound + eviction. Never cache a failure, or a document before it is validated.
- Bug fix carries a regression test that fails before the fix. A bug inherited from async-graphql is a bug here.

## Tests

- Explicit expectations. Old code is never the oracle; a one-time differential test is deleted with the old path.
- Same result on a slow, loaded runner as on an idle workstation. Wait for the asserted condition, never elapsed time. No sleeps. Control time + background work.
- Flake: remove the race. Never a longer timeout, sleep or retry.
- Useful tests are never removed to make a change pass.

## Validation cadence

- During work: formatting, `cargo check --locked` of touched crates, focused `cargo nextest run --locked -p <crate> <filter>`. Debug profile. One release-profile timing run when a speed claim needs it.
- No Clippy, no full workspace run, no cross-target sweep per change. One coordinating run when a body of work comes together: `cargo xtask ci` (`--help` lists the steps; CI runs the same), all JSON engine configurations.
- Do not re-run a clean result. Record the validated commit.
- Tests need `cargo-nextest` 0.9.143 as in CI. Doc examples: `cargo test --doc`.

## Licence and provenance

- Named sources only: async-graphql, open pull requests to it, the yaaytravel fork, or written here. All `MIT OR Apache-2.0`. Cannot show where code came from: not merged.
- Taken code keeps its author: merge or cherry-pick with original authorship; message says where from.
- Notices stay: `LICENSE-MIT` + `LICENSE-APACHE` in every published crate. No licence file, copyright line or `authors` name removed.
- New dependency: MIT, Apache-2.0, BSD, ISC, Zlib or Unicode; maintained; reason stated. No `path`/`git` dependency outside the repository, no `[patch]`, in a release.
- Foreign changes named in words: "upstream pull request 1854". No number sign, no link: GitHub would reference the other project.

## Markdown

- `CHANGELOG.md` records every change a consumer can see, under the heading of the version it ships in (`## [<version>]`), same commit. No section for the difference from async-graphql: this is a hard fork. README, crate docs and the book follow a change that makes them wrong, same change.
- Any other `.md` created, renamed, deleted or restructured: maintainer approval. This file included.
- Plans, reports, handoffs, raw measurements: conversation or outside the repository. Never committed.

## Releases

- Only the maintainer starts one. Never run the `release` workflow, `cargo xtask release publish`, `cargo publish`; never create or push a tag.
- One version for every crate. Crates published + their order: `PACKAGES` in `xtask/src/release.rs`, nowhere else. New crate: added there after its dependencies, or `publish = false`.
- Steps: version in every manifest + `[workspace.dependencies]`, `Cargo.lock`, `## [<version>]` in `CHANGELOG.md`, on top and without a date; `ci-complete` green on `main`; `release` workflow from the Actions tab on `main` as dry run; again with `dry_run` off (waits for the reviewer of `crates-io`, publishes, tags `v<version>`, GitHub release). Only the account in the repository variable `RELEASE_OWNER_ID` can run it. A pushed tag starts nothing. Stopped halfway: run again; it skips what crates.io has.
- First upload of each crate is the maintainer's, by hand, then trusted publishing for it (`release.yml`, environment `crates-io`).

## Repository hygiene

- Commits + tags SSH-signed. Never `--no-gpg-sign`. Never another author identity. No agent attribution line.
- No destructive working-tree operation in a shared checkout: `checkout --`, `restore`, `reset --hard`, `clean`, `stash`.
- Branches: `feature/…`, `bugfix/…`, `hotfix/…`.
- No push, issue, comment or pull request without the maintainer's word. Never push a tag fetched from async-graphql: this repository's tags are its own releases.
- Public text (commits, pull requests): what changed + why, in the project's terms. No process, no local path, host name, personal detail or secret.
- `Cargo.lock` committed. `--locked` always. Lock change travels with the manifest change that caused it.
- `rust-version` = oldest Rust a consumer may use; CI checks it. `rust-toolchain.toml` = the one the repository is developed with.

## Code review

- Read `SECURITY.md` + this file first. Name each rule the diff touches, holds or not. Broken rule in new code = blocking.
- Compile-time or speed claim without numbers = blocking.
- New `unsafe`, new dependency, new default feature, weaker limit: called out by name.
