// /llms.txt (https://llmstxt.org): a plain-text map of the docs for AI coding
// assistants, built from the same pages as the site so it never drifts.
import type { APIRoute } from 'astro';
import { getCollection } from 'astro:content';

const SECTIONS: [prefix: string, heading: string][] = [
  ['tutorials', 'Tutorials'],
  ['examples', 'Examples'],
  ['getting-started', 'Getting started'],
  ['cookbook', 'Cookbook'],
  ['reference', 'Reference'],
  ['architecture', 'Architecture'],
];

export const GET: APIRoute = async ({ site }) => {
  const base = (site ?? new URL('https://fablex.dev')).toString().replace(/\/$/, '');
  const pages = (await getCollection('docs')).sort((a, b) => a.id.localeCompare(b.id));
  const lines = [
    '# FableExt',
    '',
    '> Script extender, address library and mod toolchain for Fable on PC. Mods are written in Lua, Rust or C/C++ and packaged with the `fablex` CLI.',
    '',
  ];
  for (const [prefix, heading] of SECTIONS) {
    const inSection = pages.filter((p) => p.id === prefix || p.id.startsWith(`${prefix}/`));
    if (inSection.length === 0) continue;
    lines.push(`## ${heading}`, '');
    for (const p of inSection) {
      const desc = p.data.description ? `: ${p.data.description}` : '';
      lines.push(`- [${p.data.title}](${base}/${p.id}/)${desc}`);
    }
    lines.push('');
  }
  return new Response(lines.join('\n'), {
    headers: { 'Content-Type': 'text/plain; charset=utf-8' },
  });
};
