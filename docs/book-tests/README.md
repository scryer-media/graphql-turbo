# book-tests

This crate tests the Rust code examples in the pages of the book, which are in `docs/src/content/docs/` in English, and in `zh-cn/` in there in Chinese.

## How it works

Each page is included as a doc comment via `#[doc = include_str!("...")]` on an empty module in `src/lib.rs`. Running `cargo test --doc -p book-tests` compiles and runs all the embedded code blocks.

A line of a Rust block that begins with `# ` is compiled and not shown, as in the documentation of a crate. `docs/markdown.mjs` leaves it out of the site.

## Adding a new page

When a new page with Rust code blocks is added to the book:

1. Add a `#[doc = include_str!("../../src/content/docs/<page>.md")]` line to the module of its language in `src/lib.rs`
2. If the page uses a crate not already listed in `Cargo.toml`, add it as a dependency
3. Add the page to the sidebar in `docs/sidebar.mjs`, with its Chinese name

Only files containing `` ```rust `` code blocks need to be included.
