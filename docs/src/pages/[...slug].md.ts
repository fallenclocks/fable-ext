// Every docs page as Markdown at its path plus `.md` (/reference/cli.md, /index.md), as
// llmstxt.org suggests, so AI tools can fetch one page without the HTML around it.
import type { APIRoute, GetStaticPaths } from 'astro';
import { getCollection } from 'astro:content';
import { pageMarkdown, pageUrl } from '../lib/llms';

export const getStaticPaths: GetStaticPaths = async () =>
  (await getCollection('docs')).map((doc) => ({ params: { slug: doc.id }, props: { doc } }));

export const GET: APIRoute = ({ props }) => {
  const { doc } = props as { doc: Parameters<typeof pageMarkdown>[0] };
  const desc = doc.data.description ? `\n\n> ${doc.data.description}` : '';
  const text = `# ${doc.data.title}${desc}\n\nSource: ${pageUrl(doc.id)}\n\n${pageMarkdown(doc)}\n`;
  return new Response(text, { headers: { 'Content-Type': 'text/markdown; charset=utf-8' } });
};
