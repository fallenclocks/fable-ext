// The rows of the API list (/reference/api/): every Lua function and every native plugin call.
// Nothing here is written by hand. Lua comes from sdk-types/fablex_api.json, native calls from
// the comments in sdk-types/fablex_sdk.h, and the link targets from the generated Lua pages.
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

/** The first release. A function without an entry in api-added.json is in it. */
export const FIRST_VERSION = '0.1.0';

export const STATUSES = {
  stable: { label: 'Stable', meaning: 'Keeps its name, arguments and return values from the first release on.' },
  preview: { label: 'Preview', meaning: 'Can still change until we have checked it in Fable.' },
  experimental: { label: 'Experimental', meaning: 'Does nothing in Fable yet. It only works in the mock game.' },
  parked: { label: 'Parked', meaning: 'Not available in any game build today.' },
};

/** Native calls for features that Fable doesn't have yet. The rest of the plugin ABI is preview. */
const NATIVE_STATUS = {
  query_domain: 'parked',
  morph_set: 'experimental',
  morph_get: 'experimental',
  morph_value: 'experimental',
  morph_clear: 'experimental',
  content_get: 'experimental',
  content_list: 'experimental',
};

/** The anchor Starlight gives a heading that is only this name in code. */
export const anchor = (path) => path.toLowerCase().replace(/[^a-z0-9_-]/g, '');

/** The first sentence, for the one-line description. */
export function firstSentence(text) {
  const flat = text.replace(/\s+/g, ' ').trim();
  const end = flat.match(/(?<!\b(?:e\.g|i\.e))[.!?](?=\s+[A-Z`(])/);
  return end ? flat.slice(0, end.index + 1) : flat;
}

/** A header comment as Markdown paragraphs: no comment stars, Rust links or issue numbers. */
function commentText(comment) {
  return comment
    .split('\n')
    .map((l) => l.replace(/^\s*\*? ?/, '').trimEnd())
    .join('\n')
    .replace(/\[(`[^`]+`)\]/g, '$1')
    .replace(/FablexStatus::/g, '')
    .replace(/\s*\((?:ABI|appended in) 0\.\d+[^)]*\)/g, '')
    .replace(/,\s*`#\d+`\)/g, ')')
    .replace(/\s*\(`#\d+`\)/g, '')
    .split(/\n\s*\n/)
    .map((p) => p.replace(/\s+/g, ' ').trim())
    .filter(Boolean);
}

/** The function pointers of one struct in the C header, with their comments. */
export function headerFunctions(header, struct) {
  const body = header.match(new RegExp(`typedef struct ${struct} \\{([\\s\\S]*?)\\n\\} ${struct};`));
  if (!body) throw new Error(`API list: struct ${struct} is not in fablex_sdk.h`);
  const out = [];
  const field = /\/\*\*([\s\S]*?)\*\/\s*([^;]*);/g;
  for (const [, comment, decl] of body[1].matchAll(field)) {
    const fn = decl.match(/^([\s\S]*?)\(\*(\w+)\)\(([\s\S]*)\)$/);
    if (!fn) continue;
    const args = fn[3].split(',').map((a) => a.replace(/\bstruct /g, '').replace(/\s+/g, ' ').trim());
    out.push({
      name: fn[2],
      signature: `${fn[1].trim()} ${fn[2]}(\n  ${args.join(',\n  ')}\n)`,
      paragraphs: commentText(comment),
    });
  }
  const pointers = (body[1].match(/\(\*\w+\)\(/g) ?? []).length;
  if (out.length !== pointers) {
    throw new Error(`API list: read ${out.length} of ${pointers} functions in ${struct}`);
  }
  return out;
}

/** `fablex.x.y(a, b?) -> type`, as on the Lua pages. */
function luaSignature(f) {
  const args = f.params.map((p) => (p.optional ? `${p.name}?` : p.name)).join(', ');
  const returns = f.returns.map((r) => (r.name ? `${r.name}: ${r.type}` : r.type)).join(', ');
  return `${f.path}(${args})${returns ? ` -> ${returns}` : ''}`;
}

/**
 * Builds the list from its sources.
 * @param api parsed fablex_api.json
 * @param header text of fablex_sdk.h
 * @param luaPages page name to Markdown, for every page under reference/lua/
 * @param added function name to the version that added it, for anything newer than 0.1.0
 */
export function buildApiIndex({ api, header, luaPages, added }) {
  const pageOf = new Map();
  for (const [page, text] of Object.entries(luaPages)) {
    for (const [, path] of text.matchAll(/^## `([^`]+)`$/gm)) pageOf.set(path, page);
  }
  const titleOf = (page) => luaPages[page].match(/^title: "(.*)"$/m)?.[1] ?? page;

  const groups = new Map();
  const add = (key, group, entry) => {
    if (!entry.description) throw new Error(`API list: ${entry.name} has no description`);
    if (!STATUSES[entry.status]) throw new Error(`API list: ${entry.name} has status '${entry.status}'`);
    if (!groups.has(key)) groups.set(key, { ...group, entries: [] });
    groups.get(key).entries.push({ ...entry, added: added[entry.name] ?? FIRST_VERSION });
  };

  const callbacks = { title: 'Lua lifecycle functions', lang: 'lua', href: '/reference/lua/fablex/#lifecycle-functions' };
  for (const c of api.callbacks) {
    add('callbacks', callbacks, {
      id: c.name,
      name: c.name,
      lang: 'lua',
      status: 'stable',
      signature: `function ${c.name}(${c.type.match(/^fun\((.*?)\)/)?.[1] ?? ''})`,
      description: firstSentence(c.description),
      paragraphs: [c.description],
      href: callbacks.href,
    });
  }
  const methods = api.classes.flatMap((c) => c.methods ?? []);
  const functions = [...api.functions, ...methods];
  // Groups in the order of the Lua overview page, each with its functions in page order.
  const order = [...(luaPages.index ?? '').matchAll(/\]\(\/reference\/lua\/(\w+)\/\) \|/g)].map((m) => m[1]);
  const byPath = new Map(functions.map((f) => [f.path, f]));
  for (const f of functions) {
    if (!pageOf.has(f.path)) throw new Error(`API list: ${f.path} is on no Lua reference page`);
  }
  for (const page of order) {
    for (const [path, onPage] of pageOf) {
      if (onPage !== page) continue;
      const f = byPath.get(path);
      if (!f) throw new Error(`API list: ${path} is on a Lua page but not in fablex_api.json`);
      const href = `/reference/lua/${page}/#${anchor(path)}`;
      add(page, { title: titleOf(page), lang: 'lua', href: `/reference/lua/${page}/` }, {
        id: anchor(path),
        name: path,
        lang: 'lua',
        status: f.stability,
        signature: luaSignature(f),
        description: firstSentence(f.description),
        paragraphs: [f.description],
        href,
      });
    }
  }

  for (const [struct, title, prefix] of [
    ['FablexHostApi', 'Native plugin calls (FablexHostApi)', 'host-'],
    ['FablexPluginVTable', 'Native plugin callbacks (FablexPluginVTable)', 'plugin-'],
  ]) {
    for (const f of headerFunctions(header, struct)) {
      add(struct, { title, lang: 'native', href: '/reference/abi-sdk-lua/' }, {
        id: prefix + f.name,
        name: f.name,
        lang: 'native',
        status: NATIVE_STATUS[f.name] ?? 'preview',
        signature: f.signature,
        description: firstSentence(f.paragraphs[0] ?? ''),
        paragraphs: f.paragraphs,
      });
    }
  }

  const list = [...groups.values()];
  const names = new Set(list.flatMap((g) => g.entries.map((e) => e.name)));
  for (const name of [...Object.keys(NATIVE_STATUS), ...Object.keys(added)]) {
    if (!names.has(name)) throw new Error(`API list: '${name}' is not a function any more`);
  }
  return list;
}

/** Reads the sources. `docsRoot` is the docs/ folder, where Astro runs. */
export function loadApiIndex(docsRoot = process.cwd()) {
  const sdk = join(docsRoot, '..', 'sdk-types');
  const pagesDir = join(docsRoot, 'src/content/docs/reference/lua');
  if (!existsSync(pagesDir)) throw new Error(`API list: ${pagesDir} not found`);
  const read = (path) => readFileSync(path, 'utf8').replace(/\r\n/g, '\n');
  const luaPages = Object.fromEntries(
    readdirSync(pagesDir).map((f) => [f.replace(/\.md$/, ''), read(join(pagesDir, f))]),
  );
  return buildApiIndex({
    api: JSON.parse(read(join(sdk, 'fablex_api.json'))),
    header: read(join(sdk, 'fablex_sdk.h')),
    luaPages,
    added: JSON.parse(read(join(docsRoot, 'src/data/api-added.json'))),
  });
}

/** The list as Markdown, for the page's .md version and llms-full.txt. */
export function apiIndexMarkdown(groups = loadApiIndex(), site = '') {
  return groups
    .map((g) => {
      const rows = g.entries.map((e) => {
        const name = e.href ? `[\`${e.name}\`](${site}${e.href})` : `\`${e.name}\``;
        const since = e.added === FIRST_VERSION ? '' : `, added in ${e.added}`;
        return `- ${name} (${STATUSES[e.status].label}${since}): ${e.description}`;
      });
      return `## ${g.title}\n\n${rows.join('\n')}`;
    })
    .join('\n\n');
}
