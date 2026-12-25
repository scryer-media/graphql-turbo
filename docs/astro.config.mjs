// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

import { satteri } from '@astrojs/markdown-satteri';
import starlight from '@astrojs/starlight';
import { defineConfig } from 'astro/config';
import starlightLinksValidator from 'starlight-links-validator';

import { linksToPages, rustAsInDocumentation } from './markdown.mjs';
import { sidebar } from './sidebar.mjs';
import { base, site } from './site.mjs';

export default defineConfig({
  site,
  base,
  output: 'static',
  trailingSlash: 'always',
  markdown: {
    processor: satteri({ mdastPlugins: [linksToPages(base), rustAsInDocumentation] }),
  },
  integrations: [
    starlight({
      title: 'graphql-turbo',
      customCss: ['./src/figures.css'],
      defaultLocale: 'root',
      locales: {
        root: { label: 'English', lang: 'en' },
        'zh-cn': { label: '简体中文', lang: 'zh-CN' },
      },
      social: [
        {
          icon: 'github',
          label: 'GitHub',
          href: 'https://github.com/scryer-media/graphql-turbo',
        },
      ],
      sidebar,
      // A link to a page or a heading that is not there fails the build.
      plugins: [starlightLinksValidator()],
    }),
  ],
});
