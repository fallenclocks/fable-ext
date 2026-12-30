// Builds /llms.txt and /llms-full.txt (https://llmstxt.org): the docs as plain text for AI
// coding assistants. Pages come from the sidebar, in its order; MDX components are turned
// into Markdown and `?raw` code imports are inlined, so the text matches what people see.

import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { getCollection, type CollectionEntry } from 'astro:content';
import { sidebar } from '../sidebar.mjs';
import { supportedBuildsMarkdown } from './builds';
import { howItWorksMarkdown } from './how-it-works.mjs';
import { explainerMarkdown, explainers } from './explainers.mjs';
import { archStoryMarkdown } from './arch-story.mjs';
import { apiIndexMarkdown } from './api-index.mjs';

export const SITE = 'https://fablex.dev';

type Doc = CollectionEntry<'docs'>;
type SidebarItem = { label: string; slug?: string; items?: SidebarItem[] };

export interface Section {
  label: string;
  pages: Doc[];
}

export function pageUrl(slug: string): string {
  return slug === 'index' || slug === '' ? `${SITE}/` : `${SITE}/${slug}/`;
}

/** Docs grouped by sidebar section, in sidebar order. Pages not in the sidebar go last. */
export async function sections(): Promise<Section[]> {
  const docs = await getCollection('docs');
  const byId = new Map(docs.map((d) => [d.id, d]));
  const used = new Set<string>();
  const out: Section[] = [];

  const collect = (items: SidebarItem[], into: Doc[]) => {
    for (const item of items) {
      if (item.slug !== undefined) {
        const doc = byId.get(item.slug);
        if (!doc) throw new Error(`llms.txt: sidebar slug '${item.slug}' has no page`);
        into.push(doc);
        used.add(doc.id);
      }
      if (item.items) collect(item.items, into);
    }
  };
  for (const group of sidebar as SidebarItem[]) {
    const pages: Doc[] = [];
    collect(group.items ?? [], pages);
    out.push({ label: group.label, pages });
  }
  const rest = docs
    .filter((d) => !used.has(d.id) && d.id !== 'index')
    .sort((a, b) => a.id.localeCompare(b.id));
  if (rest.length > 0) out.push({ label: 'Other pages', pages: rest });
  return out;
}

function attr(tag: string, name: string): string | undefined {
  const m = tag.match(new RegExp(`${name}=(?:"([^"]*)"|'([^']*)'|\\{([^}]*)\\})`));
  return m ? (m[1] ?? m[2] ?? m[3]) : undefined;
}

function absolute(href: string): string {
  return href.startsWith('/') ? `${SITE}${href}` : href;
}

/** A page's body as plain Markdown. */
export function pageMarkdown(doc: Doc): string {
  let body = doc.body ?? '';
  const raw = new Map<string, string>();

  if (doc.filePath?.endsWith('.mdx')) {
    const dir = dirname(resolve(process.cwd(), doc.filePath));
    body = body.replace(
      /^import\s+(\w+)\s+from\s+['"]([^'"]+)\?raw['"];?\s*$/gm,
      (_all, name: string, path: string) => {
        raw.set(name, readFileSync(resolve(dir, path), 'utf8'));
        return '';
      },
    );
    body = body.replace(/^import\s.+$/gm, '');

    body = body.replace(/<Code\b[^>]*\/>/g, (tag) => {
      const code = raw.get(attr(tag, 'code') ?? '');
      if (code === undefined) throw new Error(`llms.txt: unresolved <Code> in ${doc.id}`);
      const lang = attr(tag, 'lang') ?? '';
      const title = attr(tag, 'title');
      const head = title ? `${title}:\n\n` : '';
      return `${head}\`\`\`${lang}\n${code.replace(/\n$/, '')}\n\`\`\``;
    });
    body = body.replace(/<LinkCard\b[^>]*\/>/g, (tag) => {
      const desc = attr(tag, 'description');
      return `- [${attr(tag, 'title') ?? ''}](${absolute(attr(tag, 'href') ?? '')})${desc ? `: ${desc}` : ''}`;
    });
    body = body.replace(/<Card\b[^>]*>/g, (tag) => `**${attr(tag, 'title') ?? ''}**\n`);
    body = body.replace(/<Aside\b[^>]*>/g, (tag) => {
      const kind = attr(tag, 'type') ?? 'note';
      const title = attr(tag, 'title');
      return `**${kind[0].toUpperCase()}${kind.slice(1)}${title ? `: ${title}` : ''}.**`;
    });
    body = body.replace(/<SupportedBuilds\s*\/>/g, () => supportedBuildsMarkdown());
    for (const name of Object.keys(explainers)) {
      body = body.replace(new RegExp(`<${name}\\s*/>`, 'g'), () => explainerMarkdown(name));
    }
    body = body.replace(/<HowItWorks\s*\/>/g, () => howItWorksMarkdown());
    body = body.replace(/<ApiIndex\s*\/>/g, () => apiIndexMarkdown());
    body = body.replace(
      /<LogReader\s*\/>/g,
      '(Interactive tool: open this page in a browser and drop a log file on it.)',
    );
    body = body.replace(/<\/?(?:Card|CardGrid|Steps|Aside|Tabs|TabItem)\b[^>]*>/g, '');
  }

  // The homepage's arch is in its hero, not in its text.
  if (doc.id === 'index') body = `${body.trim()}\n\n## FableExt, step by step\n\n${archStoryMarkdown()}`;

  body = body.replace(/\]\((\/[^)\s]*)\)/g, (_all, href: string) => `](${absolute(href)})`);
  return body.replace(/\n{3,}/g, '\n\n').trim();
}
