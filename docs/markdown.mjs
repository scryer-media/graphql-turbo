// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// What the pages have that is not in Markdown as Astro knows it.

import { posix } from 'node:path';

/// `[x](other_page.md#heading)` works on GitHub, and is a link to that page here.
export const linksToPages = (base) => ({
  name: 'links-to-pages',
  link(node, ctx) {
    const [, path, heading] = /^([^:#]+)\.md(#.*)?$/.exec(node.url) ?? [];
    if (path === undefined || path.startsWith('/')) return;
    const directory = posix.dirname(ctx.fileURL.pathname.split('/src/content/docs/')[1]);
    const page = posix.join(base, directory, path === 'index' ? '' : path, '/');
    ctx.setProperty(node, 'url', page + (heading ?? ''));
  },
});

/// Rust is shown as `rustdoc` does it: without the lines that begin with `# `, which are
/// there for `docs/book-tests` to compile, and without `ignore` and the like after the name
/// of the language.
export const rustAsInDocumentation = {
  name: 'rust-as-in-documentation',
  code(node, ctx) {
    if (!/^rust(,|$)/.test(node.lang ?? '')) return;
    const shown = node.value
      .split('\n')
      .filter((line) => !/^\s*#( |$)/.test(line))
      .join('\n')
      .replace(/^\n+/, '');
    ctx.setProperty(node, 'lang', 'rust');
    ctx.setProperty(node, 'value', shown);
  },
};
