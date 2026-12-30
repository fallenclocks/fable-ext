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
        'Open-source Fable (2027) modding framework, script extender and address library for PC (Steam), with Lua, Rust and C++ SDKs.',
      // A PNG because Google Search doesn't list SVG among the favicon formats it accepts.
      // Keep this address the same if the picture changes.
      logo: { src: './src/assets/logo.svg', alt: '' },
      favicon: '/favicon-96x96.png',
      social: [
        {
          icon: 'github',
          label: 'GitHub',
          href: 'https://github.com/fallenclocks/fable-ext',
        },
      ],
      plugins: [starlightLinksValidator()],
      sidebar,
      components: { Hero: './src/components/Hero.astro', SiteTitle: './src/components/SiteTitle.astro' },
      head: [
        { tag: 'link', attrs: { rel: 'apple-touch-icon', href: '/apple-touch-icon.png' } },
        // The picture Discord, Reddit and others show for a link to any page.
        { tag: 'meta', attrs: { property: 'og:image', content: 'https://fablex.dev/social-preview.png' } },
        { tag: 'meta', attrs: { property: 'og:image:type', content: 'image/png' } },
        { tag: 'meta', attrs: { property: 'og:image:width', content: '1200' } },
        { tag: 'meta', attrs: { property: 'og:image:height', content: '630' } },
        {
          tag: 'meta',
          attrs: {
            property: 'og:image:alt',
            content: 'FableExt, the modding framework, script extender and address library for Fable (2027) on PC',
          },
        },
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
                  'Documentation for FableExt, the open-source modding framework, script extender and address library for Fable (2027) on PC.',
                about: { '@id': 'https://fablex.dev/#project' },
              },
              {
                '@type': 'SoftwareSourceCode',
                '@id': 'https://fablex.dev/#project',
                name: 'FableExt',
                alternateName: ['fable-ext', 'fablex'],
                description:
                  'Open-source modding framework, script extender and address library for Fable (2027) on PC (Steam).',
                keywords:
                  'Fable 2027, Fable modding framework, Fable script extender, Fable address library, Fable mods, Fable mod loader',
                codeRepository: 'https://github.com/fallenclocks/fable-ext',
                programmingLanguage: ['Rust', 'Lua', 'C++'],
                runtimePlatform: 'Windows',
                license: [
                  'https://spdx.org/licenses/MPL-2.0.html',
                  'https://spdx.org/licenses/MIT.html',
                ],
                url: 'https://fablex.dev/',
                sameAs: ['https://github.com/fallenclocks/fable-ext'],
                about: {
                  '@type': 'VideoGame',
                  name: 'Fable',
                  datePublished: '2027-02-23',
                  author: { '@type': 'Organization', name: 'Playground Games' },
                  publisher: { '@type': 'Organization', name: 'Xbox Game Studios' },
                  gamePlatform: 'PC',
                },
              },
            ],
          }),
        },
        { tag: 'link', attrs: { rel: 'alternate', type: 'text/plain', title: 'llms.txt', href: '/llms.txt' } },
      ],
      customCss: ['@fontsource/alegreya/latin-800.css', './src/styles/custom.css'],
    }),
  ],
});
