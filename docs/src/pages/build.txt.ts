// The commit this copy of the site was built from. CI waits for it to change on the live
// site before telling search engines (IndexNow) which pages changed.
import type { APIRoute } from 'astro';
import { execSync } from 'node:child_process';

function commit(): string {
  const fromEnv = process.env.WORKERS_CI_COMMIT_SHA ?? process.env.GITHUB_SHA;
  if (fromEnv) return fromEnv;
  try {
    return execSync('git rev-parse HEAD', { encoding: 'utf8' }).trim();
  } catch {
    return 'unknown';
  }
}

export const GET: APIRoute = () =>
  new Response(`${commit()}\n`, { headers: { 'Content-Type': 'text/plain; charset=utf-8' } });
