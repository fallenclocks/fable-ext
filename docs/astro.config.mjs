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
      customCss: ['./src/styles/custom.css'],
    }),
  ],
});
