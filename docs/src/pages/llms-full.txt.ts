import type { APIRoute } from 'astro';
import { pageMarkdown, pageUrl, sections } from '../lib/llms';

export const GET: APIRoute = async () => {
  const parts = [
    '# FableExt documentation (full text)',
    '',
    'Every page of the FableExt docs, in sidebar order, as Markdown. Generated from the docs',
    'source at build time; the index is /llms.txt.',
  ];
  for (const section of await sections()) {
    for (const page of section.pages) {
      parts.push(
        '',
        '---',
        '',
        `# ${page.data.title}`,
        '',
        `Source: ${pageUrl(page.id)} (section: ${section.label})`,
        '',
        pageMarkdown(page),
      );
    }
  }
  return new Response(`${parts.join('\n')}\n`, {
    headers: { 'Content-Type': 'text/plain; charset=utf-8' },
  });
};
