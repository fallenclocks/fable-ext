import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import starlightLinksValidator from 'starlight-links-validator';
import { sidebar } from './src/sidebar.mjs';

export default defineConfig({
  site: 'https://fablex.dev',
  output: 'static',
  integrations: [
    starlight({
      title: 'FableExt',
      description:
        'Clean-room modding framework, Tier 1/2/3 SDK, CLI toolchain, and Mod Organizer 2 suite for Fable on PC.',
      social: [
        {
          icon: 'github',
          label: 'GitHub',
          href: 'https://github.com/fallenclocks/fable-ext',
        },
      ],
      plugins: [starlightLinksValidator()],
      sidebar,
      head: [
        {
          tag: 'script',
          attrs: { type: 'application/ld+json' },
          content: JSON.stringify({
            '@context': 'https://schema.org',
            '@graph': [
              {
                '@type': 'WebSite',
                name: 'FableExt',
                url: 'https://fablex.dev/',
                description:
                  'Documentation for FableExt, the script extender and address library for Fable on PC.',
              },
              {
                '@type': 'SoftwareSourceCode',
                name: 'FableExt',
                description:
                  'Open-source script extender, address library and modding SDK for Fable on PC.',
                codeRepository: 'https://github.com/fallenclocks/fable-ext',
                programmingLanguage: ['Lua', 'Rust', 'C++'],
                url: 'https://fablex.dev/',
              },
            ],
          }),
        },
        { tag: 'link', attrs: { rel: 'alternate', type: 'text/plain', title: 'llms.txt', href: '/llms.txt' } },
      ],
      customCss: ['./src/styles/custom.css'],
    }),
  ],
});
