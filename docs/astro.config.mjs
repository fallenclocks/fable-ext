import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import starlightLinksValidator from 'starlight-links-validator';

export default defineConfig({
  site: 'https://fable-ext-docs.pages.dev',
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
      sidebar: [
        {
          label: 'Tutorials',
          items: [
            { label: 'Start here', slug: 'tutorials' },
            { label: 'Your first Lua mod', slug: 'tutorials/first-lua-mod' },
            { label: 'Your first Rust mod', slug: 'tutorials/first-rust-mod' },
            { label: 'Your first C++ mod', slug: 'tutorials/first-cpp-mod' },
            { label: 'Example gallery', slug: 'examples/gallery' },
          ],
        },
        {
          label: 'Getting Started',
          items: [
            { label: 'Installation & Proton', slug: 'getting-started/installation' },
            { label: 'Troubleshooting (players)', slug: 'getting-started/troubleshooting' },
            { label: 'Verifying Downloads', slug: 'getting-started/verifying-downloads' },
            { label: 'Scaffolding with fablex new', slug: 'getting-started/scaffolding' },
            { label: 'MO2 & Nexus Packaging', slug: 'getting-started/mo2-and-nexus' },
            { label: 'Vortex Diagnostics (post-launch)', slug: 'getting-started/vortex' },
          ],
        },
        {
          label: 'Cookbook',
          items: [
            { label: 'Tier 1: Patches & Assets', slug: 'cookbook/tier1-patches-and-assets' },
            { label: 'Tier 2: Lua 5.4 Scripting', slug: 'cookbook/tier2-lua-scripting' },
            { label: 'Tier 3: Native C/Rust Plugins', slug: 'cookbook/tier3-native-plugins' },
            { label: 'Write a cheat mod', slug: 'cookbook/write-a-cheat-mod' },
            { label: 'Expose a framework API', slug: 'cookbook/expose-a-framework-api' },
            { label: 'Replace a body mesh (preview)', slug: 'cookbook/replace-a-body-mesh' },
            { label: 'UI, Shops, Meshes & Quests', slug: 'cookbook/rpg-recipes' },
          ],
        },
        {
          label: 'Reference',
          items: [
            { label: 'FX-E* Error Code Catalog', slug: 'reference/error-codes' },
            { label: 'CLI Reference (fablex)', slug: 'reference/cli' },
            { label: 'Mesh tools (fablex mesh)', slug: 'reference/mesh-tools' },
            { label: 'Blender add-on (preview)', slug: 'reference/blender-addon' },
            { label: 'JSON Schemas', slug: 'reference/schemas' },
            { label: 'Settings Description (config.ui.toml)', slug: 'reference/settings-schema' },
            { label: 'Mod Settings Menu', slug: 'reference/settings-menu' },
            { label: 'In-game Console', slug: 'reference/console' },
            { label: 'Overlay Windows', slug: 'reference/overlay-windows' },
            { label: 'Binary XML (.bxml) Format', slug: 'reference/bxml-format' },
            { label: 'ABI, Rust SDK & LuaLS API', slug: 'reference/abi-sdk-lua' },
            { label: 'Runtime Boot & Config', slug: 'reference/runtime-config' },
            { label: 'RPG Domains (0.x-experimental)', slug: 'reference/rpg-domains' },
            { label: 'Address Library & Hooks', slug: 'reference/address-library' },
            { label: 'Licensing', slug: 'reference/licensing' },
          ],
        },
        {
          label: 'Architecture',
          items: [
            { label: 'Workspace Crate DAG', slug: 'architecture/workspace-dag' },
            { label: 'USVFS & DirectStorage Layering', slug: 'architecture/vfs-and-directstorage' },
            { label: 'Runtime Asset Serving', slug: 'architecture/runtime-asset-serving' },
            { label: 'Character Extension Points', slug: 'architecture/character-extension-points' },
            { label: 'glTF Conventions for Meshes (preview)', slug: 'architecture/gltf-conventions' },
            { label: 'Fault Isolation & SEH Crash Bundles', slug: 'architecture/fault-isolation-and-seh' },
            { label: 'Day-1 Recon Triage Playbook', slug: 'architecture/day1-recon-playbook' },
            { label: 'In-Game Self-Test', slug: 'architecture/in-game-self-test' },
            { label: 'Fable Day-One Checklist', slug: 'architecture/fable-day-one' },
            { label: 'Release-Day Runbook', slug: 'architecture/release-day-runbook' },
            { label: 'Pause Menu Integration (plan)', slug: 'architecture/pause-menu-integration' },
          ],
        },
      ],
    }),
  ],
});
