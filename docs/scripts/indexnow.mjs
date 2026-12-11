// Tells Bing, Yandex, Seznam, Naver and other IndexNow engines which fablex.dev pages
// changed, once the new build is live. Google does not use IndexNow; it reads the sitemap.
//
//   node scripts/indexnow.mjs <commit-sha> [<before-sha>|--all]
//
// Waits (up to 20 minutes) for https://fablex.dev/build.txt to show <commit-sha>, then
// submits the URLs of docs pages changed since <before-sha>, or every sitemap URL with --all
// or when the sidebar/config changed. The key file is public by design (IndexNow checks it).
import { execFileSync } from 'node:child_process';
import { readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const SITE = 'https://fablex.dev';
const HOST = 'fablex.dev';
const publicDir = fileURLToPath(new URL('../public/', import.meta.url));
const keyFile = readdirSync(publicDir).find((f) => /^[0-9a-f]{32}\.txt$/.test(f));
if (!keyFile) throw new Error('indexnow: no <32 hex>.txt key file in docs/public');
const key = keyFile.slice(0, -4);

const [sha, before] = process.argv.slice(2);
if (!sha) throw new Error('usage: indexnow.mjs <commit-sha> [<before-sha>|--all]');

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitForDeploy() {
  for (let i = 0; i < 40; i++) {
    try {
      const res = await fetch(`${SITE}/build.txt`, { cache: 'no-store' });
      if (res.ok && (await res.text()).trim() === sha) return true;
    } catch {}
    await sleep(30_000);
  }
  return false;
}

function changedUrls() {
  if (!before || before === '--all' || /^0+$/.test(before)) return null;
  let files;
  try {
    files = execFileSync('git', ['diff', '--name-only', before, sha, '--', '.'], { encoding: 'utf8' })
      .split('\n')
      .filter(Boolean);
  } catch {
    return null; // before-sha unknown (force push): resubmit everything
  }
  const urls = new Set();
  for (const f of files) {
    const m = f.match(/^docs\/src\/content\/docs\/(.+)\.mdx?$/);
    if (m) {
      const slug = m[1].replace(/(^|\/)index$/, '');
      urls.add(slug ? `${SITE}/${slug}/` : `${SITE}/`);
    } else if (/^docs\/(astro\.config\.mjs|src\/sidebar\.mjs|src\/(components|lib|data)\/)/.test(f)) {
      return null; // site-wide change
    }
  }
  if (urls.size > 0) urls.add(`${SITE}/llms.txt`).add(`${SITE}/llms-full.txt`);
  return [...urls];
}

async function sitemapUrls() {
  const index = await (await fetch(`${SITE}/sitemap-index.xml`)).text();
  const urls = [];
  for (const [, map] of index.matchAll(/<loc>([^<]+)<\/loc>/g)) {
    const xml = await (await fetch(map)).text();
    for (const [, loc] of xml.matchAll(/<loc>([^<]+)<\/loc>/g)) urls.push(loc);
  }
  return [...urls, `${SITE}/llms.txt`, `${SITE}/llms-full.txt`];
}

// Decide before waiting, so commits that don't touch the docs finish at once.
const changed = changedUrls();
if (changed && changed.length === 0) {
  console.log('indexnow: no docs pages changed; nothing to submit.');
  process.exit(0);
}
if (!(await waitForDeploy())) {
  console.log(`indexnow: ${SITE}/build.txt never showed ${sha}; skipping (deploy late or failed).`);
  process.exit(0);
}
const urls = changed ?? (await sitemapUrls());
const res = await fetch('https://api.indexnow.org/indexnow', {
  method: 'POST',
  headers: { 'Content-Type': 'application/json; charset=utf-8' },
  body: JSON.stringify({ host: HOST, key, keyLocation: `${SITE}/${keyFile}`, urlList: urls.slice(0, 10_000) }),
});
console.log(`indexnow: submitted ${urls.length} URL(s): HTTP ${res.status}`);
for (const u of urls.slice(0, 50)) console.log(`  ${u}`);
// 200/202 = accepted. 403/422 usually mean the key file isn't live yet; don't fail the docs job.
if (res.status >= 500) process.exitCode = 1;
