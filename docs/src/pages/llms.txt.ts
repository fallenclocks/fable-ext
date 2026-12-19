import type { APIRoute } from 'astro';
import { SITE, pageUrl, sections } from '../lib/llms';

export const GET: APIRoute = async () => {
  const lines = [
    '# FableExt',
    '',
    '> FableExt is an open-source modding framework, script extender and address library for',
    '> Fable (2027) on PC (Steam), not for the older Fable games: a Lua 5.4 scripting',
    '> API, a C ABI for native plugins in Rust or C++, an address library, a settings menu and the',
    '> `fablex` command-line tool. `fablex run` loads a mod in a headless mock game for a quick',
    '> check; always test the finished mod in the real game.',
    '',
    'Notes for coding assistants:',
    '',
    '- Look up Lua functions with `fablex api <name>` instead of guessing; the whole Lua API is',
    `  [fablex_api.json](${SITE}/api/fablex_api.json) (LuaLS stubs: [fablex_api.lua](${SITE}/api/fablex_api.lua)).`,
    '- Check every change with `fablex run . --expect "<log text>"` (add `--json` for a report) and',
    '  `fablex check ..`. Errors carry `FX-*` codes: `fablex explain <code>` says how to fix them.',
    '- `fablex new <id> --lang lua|rust|cpp` writes an `AGENTS.md` with the rules for that kind of mod.',
    `- Every page below as one file: [llms-full.txt](${SITE}/llms-full.txt). Any single page is`,
    `  also served as Markdown: add \`.md\` to its path, for example ${SITE}/reference/cli.md.`,
    '',
  ];
  for (const section of await sections()) {
    lines.push(`## ${section.label}`, '');
    for (const page of section.pages) {
      const desc = page.data.description ? `: ${page.data.description}` : '';
      lines.push(`- [${page.data.title}](${pageUrl(page.id)})${desc}`);
    }
    lines.push('');
  }
  return new Response(lines.join('\n'), {
    headers: { 'Content-Type': 'text/plain; charset=utf-8' },
  });
};
