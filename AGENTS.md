# Agent and contributor rules for graphql-turbo

These rules apply to every automated agent and every human contributor.

## What this repository is

`graphql-turbo` is a GraphQL server library for Rust. It began as a fork of
[async-graphql](https://github.com/async-graphql/async-graphql), MIT OR
Apache-2.0, taken at its commit `82cd1f15` (8.0.0-rc.5). It is a hard fork: it
is not rebased onto async-graphql and nothing is sent back there. The history
is kept, so `git log` and `git blame` still name the original authors. The
fork was made for three reasons:

1. **Maintenance.** Fixes that wait upstream are taken, and bugs are fixed and
   released here.
2. **Compile time.** Crates that define a schema with this library should
   build much faster, on small CI machines above all.
3. **JSON.** sonic-rs as an optional feature for reading and writing JSON,
   next to serde_json.

## Layout

- The root is the `graphql-turbo` crate. `derive/`, `parser/` and `value/` are
  the crates it is built from.
- `integrations/` holds one crate for each supported web framework, axum and
  actix-web. Those for poem, rocket and warp are not carried by the fork.
- `extras/` holds optional extensions.
- `docs/` is the book, in English and Chinese. `docs/book-tests` compiles its
  examples.
- `xtask/` holds the repository tasks.
- `benches/compile-schema` is what `cargo xtask compile-bench` builds.
- `parser/src/parse/generated.rs` is generated from `graphql.pest`. The test
  `parser/tests/codegen.rs` checks that it is up to date, and rewrites it when
  it is not. Do not edit it by hand.

## Divergence rules

1. **Every change is ours to make.** There is no upstream to confine a diff
   for. Change what the work needs, where it lives.
2. **Bugs are fixed here.** A bug inherited from graphql-turbo is a bug in this
   library; it is fixed and released here, with a test that fails without the
   fix.
3. **Keep the `## Fork` section of `CHANGELOG.md` honest.** It records how this
   repository differs from the commit it was taken at. A change that adds to
   that difference is noted there in the same commit.
4. **Name foreign changes in words.** Write "upstream pull request 1854", not a
   number sign with the number or a link to it: GitHub would add a reference to
   the other project's page.

## Licence and provenance

Every crate is `MIT OR Apache-2.0`.

- **Named sources only.** Code comes from async-graphql, from open pull requests
  to it, from the
  [yaaytravel/async-graphql](https://github.com/yaaytravel/async-graphql) fork,
  or is written here. All of it is `MIT OR Apache-2.0`. A change that cannot
  show where its code came from is not merged.
- **Taken code keeps its author.** Merge it, or cherry-pick it with the original
  authorship. The commit message says where it came from.
- **Notices stay.** Every published crate carries `LICENSE-MIT` and
  `LICENSE-APACHE` in its own directory. Do not remove a licence file, a
  copyright line or a name from a manifest's `authors`.
- New dependencies must be MIT, Apache-2.0, BSD, ISC, Zlib or Unicode
  licensed, and the change says why it needs one. Anything else is refused.

## Code rules

- **`unsafe` is denied by default.** A crate denies or forbids it as a whole, and
  allows it only for a named module that needs it: today `escape` in the value
  crate and `registry::static_desc` in the root crate. Every block carries a
  `SAFETY:` comment that says why it is sound.
- **SIMD and intrinsics are welcome where they pay off,** which is on a hot path
  the change names, such as writing JSON strings. Inline assembly is not used.
  Each kernel has:
  - a portable twin that does the same without intrinsics;
  - detection at run time, unless the target guarantees the feature;
  - a test that both give the same result over the edge cases: empty input,
    input shorter than a vector, input that straddles the edge of a vector, and
    input in which every byte needs handling.
- **Requests are hostile.** A query, its variables and an upload are chosen by
  whoever sends them. No request panics, hangs, overflows the stack or reserves
  memory by a number it states. One that does is a security bug, and gets a
  regression test.
- Results follow the [GraphQL specification](https://spec.graphql.org/). Where
  the library and the specification differ, the library is wrong.
- An optional feature does not change the result of a query.
- **A dependency costs every consumer a build.** Prefer none. Make one that only
  some consumers need optional.
- A claim about compile time or speed comes with a measurement that names the
  schema, the machine and the compiler. Raw results stay outside the repository.
- Wait for a condition in a test, never for time to pass.

## Compile-time work

`cargo xtask compile-bench` builds `benches/compile-schema`, a crate with a large
schema, and everything below it from nothing, and prints what that cost.
**Every change made for compile time reports this table before and after it.**

- Write each run to a file with `--json` and print the difference with
  `cargo xtask compile-bench compare before.json after.json`.
- The sizes come first: the lines of LLVM IR, the functions and the rlib of the
  consumer, and the number of units built. They do not depend on what else the
  machine is doing.
- `cargo xtask compile-bench ir-report` says where the LLVM IR comes from: which
  functions are copied into the consumer, how often and how large they are.
- The times come second. Take both runs on the same machine, one after the
  other, with `--runs 3` or more, and give the load averages that are printed.
- The schema is generated. Change `xtask/src/compile_bench/schema.rs`, run
  `cargo xtask compile-bench generate` and commit both. Numbers from before such
  a change cannot be compared with those from after it.

The crate is a workspace of its own, so no other command builds it, CI included.

## Releases

Only the maintainer starts a release. Do not run the `release` workflow, the
`publish` and `tag` steps of `cargo xtask release` or `cargo publish`, and do not
create or push a tag.

`.github/workflows/release.yml` makes a release, through the steps that
`cargo xtask release --help` lists. The crates it publishes, and their order, are
the `PACKAGES` list in `xtask/src/release.rs` and nowhere else. A new crate is
added there, after the crates it depends on, or has `publish = false`.

1. On `main`, set the version in every manifest and in
   `[workspace.dependencies]`, update `Cargo.lock`, and add a
   `## <version> - <YYYY-MM-DD>` section to `CHANGELOG.md` below `## Fork`.
   `graphql-turbo-extras` has a version of its own, and is published when that
   changes. Wait until `ci-complete` has passed on that commit.
2. Run the workflow on `main` with the version. It is a dry run unless `dry_run`
   is turned off. A dry run makes every check and publishes nothing.
3. Run it again with `dry_run` off. It publishes the crates, creates the tag
   `v<version>` and the GitHub release. `cargo xtask release tag` starts the same
   from a checkout, with a signed tag.

A release that stopped halfway is run again: it leaves out what is already on
crates.io.

**The first upload of each crate is manual.** crates.io lets a workflow publish
only a crate that exists. The maintainer runs
`cargo xtask release check package publish` with a crates.io token, and then sets
up trusted publishing for the crate: this repository, the workflow
`release.yml` and the environment `crates-io`. The same goes for a crate that is
added later, before the release that first contains it.

## Repository hygiene

- Commits are SSH-signed. Never pass `--no-gpg-sign`.
- Never run destructive git working-tree operations (`checkout --`, `restore`,
  `reset --hard`, `clean`, `stash`) in a shared checkout.
- Branch names use gitflow prefixes: `feature/…`, `bugfix/…`, `hotfix/…`.
- Do not push. The maintainer pushes. Never push a tag fetched from
  graphql-turbo: this repository's tags are its own releases.
- No local path, host name, personal detail or secret in a file or a commit
  message.
- `cargo xtask ci fmt clippy build test` must pass before a commit is proposed.
  `cargo xtask ci --help` lists every check; CI runs them through the same
  command. They cover the core crates and the axum and
  actix-web integrations.
- The tests need `cargo-nextest`, version 0.9.143 as in CI. Documentation
  examples run through `cargo test --doc`.
- `Cargo.lock` is committed. Pass `--locked` to Cargo, and commit a change to
  the lock file together with the manifest change that caused it.
- The `rust-version` in `Cargo.toml` is the oldest Rust that consumers may use,
  and CI checks it. `rust-toolchain.toml` names the one the repository is
  developed with.
