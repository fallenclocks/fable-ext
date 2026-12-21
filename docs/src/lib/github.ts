// Release and patch-day data from the GitHub API, for the Download & releases page and the
// Status page. The pages render it at build time and then refresh it in the browser, so they
// stay current between docs deploys (a new release or a patch-day pull request does not
// redeploy the site). Everything here must work in Node and in the browser.

export const REPO = 'fallenclocks/fable-ext';
export const REPO_URL = `https://github.com/${REPO}`;
const API = `https://api.github.com/repos/${REPO}`;

/** FableExt's Nexus Mods page. Empty until the page exists; the pages then say "at launch". */
export const NEXUS_URL = '';

export interface ReleaseAsset {
  name: string;
  url: string;
  size: number;
  /** Hex SHA-256 from GitHub's asset digest, when GitHub reports one. */
  sha256?: string;
}

export interface Release {
  tag: string;
  name: string;
  url: string;
  publishedAt: string;
  prerelease: boolean;
  /** Release notes as HTML, already sanitized by GitHub. */
  bodyHtml: string;
  assets: ReleaseAsset[];
}

export interface PatchDayPr {
  number: number;
  title: string;
  url: string;
  draft: boolean;
  steamBuild: string;
}

export interface GithubData {
  /** FableExt releases (tags v*), newest first. */
  releases: Release[];
  /** ID table releases (tags ids-v*), newest first. */
  idTables: Release[];
  /** Open patch-day pull requests (branches addrlib/steam-build-*); null if they could not be read. */
  patchDay: PatchDayPr[] | null;
}

async function getJson(path: string, html = false): Promise<any> {
  const headers: Record<string, string> = {
    Accept: html ? 'application/vnd.github.html+json' : 'application/vnd.github+json',
  };
  // A token avoids the 60-requests-an-hour limit in CI. Never present in the browser bundle:
  // `process` does not exist there.
  const token = typeof process !== 'undefined' ? process.env?.GITHUB_TOKEN : undefined;
  let res = await fetch(`${API}${path}`, {
    headers: token ? { ...headers, Authorization: `Bearer ${token}` } : headers,
    signal: AbortSignal.timeout(8000),
  });
  // A token that does not work for this repository: the public API still does.
  if (token && res.status === 401) {
    res = await fetch(`${API}${path}`, { headers, signal: AbortSignal.timeout(8000) });
  }
  if (!res.ok) throw new Error(`GitHub API ${path}: HTTP ${res.status}`);
  return res.json();
}

function toRelease(r: any): Release {
  return {
    tag: r.tag_name,
    name: r.name || r.tag_name,
    url: r.html_url,
    publishedAt: r.published_at ?? r.created_at,
    prerelease: !!r.prerelease,
    bodyHtml: r.body_html ?? '',
    assets: (r.assets ?? []).map((a: any) => ({
      name: a.name,
      url: a.browser_download_url,
      size: a.size,
      sha256: typeof a.digest === 'string' && a.digest.startsWith('sha256:') ? a.digest.slice(7) : undefined,
    })),
  };
}

/** Fetches everything the two pages show. Throws if GitHub cannot be reached. */
export async function fetchGithubData(): Promise<GithubData> {
  const [rels, pulls] = await Promise.all([
    getJson('/releases?per_page=50', true),
    getJson('/pulls?state=open&per_page=100').catch(() => null),
  ]);
  const published = (rels as any[]).filter((r) => !r.draft).map(toRelease);
  return {
    releases: published.filter((r) => /^v\d/.test(r.tag)),
    idTables: published.filter((r) => r.tag.startsWith('ids-v')),
    patchDay: pulls === null ? null : (pulls as any[])
      .filter((p) => typeof p.head?.ref === 'string' && p.head.ref.startsWith('addrlib/steam-build-'))
      .map((p) => ({
        number: p.number,
        title: p.title,
        url: p.html_url,
        draft: !!p.draft,
        steamBuild: p.head.ref.slice('addrlib/steam-build-'.length),
      })),
  };
}

/** Build-time fetch: never fails the docs build, the browser fills the page in instead. */
export async function fetchGithubDataAtBuild(): Promise<GithubData | null> {
  try {
    return await fetchGithubData();
  } catch (err) {
    console.warn(`[fablex docs] release data not fetched at build time: ${(err as Error).message}`);
    return null;
  }
}

// ---- Rendering (shared by the static page and the browser refresh) ------------------------

export function esc(s: string): string {
  return s.replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]!);
}

export function formatDate(iso: string): string {
  return new Date(iso).toLocaleDateString('en-GB', { day: 'numeric', month: 'long', year: 'numeric', timeZone: 'UTC' });
}

function formatSize(bytes: number): string {
  return bytes >= 1024 * 1024 ? `${(bytes / 1024 / 1024).toFixed(1)} MB` : `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

/** What a release asset is, in player terms. */
export function describeAsset(name: string): string {
  if (name.endsWith('-win64-runtime.zip')) return 'FableExt for players (Windows — DLLs & data only)';
  if (name.endsWith('-win64-diagnostics.zip')) return 'Optional diagnostics & crash watcher (Windows — fablex.exe doctor, crashwatch minidumps, helper scripts)';
  if (name.endsWith('-mo2-plugin.zip')) return 'Mod Organizer 2 plugin';
  if (name.endsWith('-vortex-extension.zip')) return 'Vortex diagnostics extension';
  if (name.endsWith('-win64-sdk-cli.zip')) return 'SDK & fablex CLI for mod authors (Windows)';
  if (name.endsWith('-linux-x64-cli.tar.gz')) return 'fablex CLI for mod authors (Linux)';
  if (name.endsWith('-win64-symbols.zip')) return 'Windows debug symbols (.pdb) for crash dump analysis';
  if (/^fablex-ids-.*\.zip$/.test(name)) return 'ID table update: optional, overrides the one included with FableExt';
  if (name === 'SHA256SUMS.txt') return 'Checksums of every file above';
  return '';
}

/** The player download of a release, if it has one. */
export function runtimeAsset(r: Release): ReleaseAsset | undefined {
  return r.assets.find((a) => a.name.endsWith('-win64-runtime.zip'));
}

function assetTable(r: Release): string {
  if (r.assets.length === 0) return '';
  const rows = r.assets
    .map((a) => {
      const what = describeAsset(a.name);
      const hash = a.sha256
        ? `<code class="fx-hash">${esc(a.sha256)}</code>`
        : a.name === 'SHA256SUMS.txt'
          ? ''
          : '<span class="fx-muted">see SHA256SUMS.txt</span>';
      return `<tr><td><a href="${esc(a.url)}">${esc(a.name)}</a>${what ? `<br><small>${esc(what)}</small>` : ''}</td><td>${formatSize(a.size)}</td><td>${hash}</td></tr>`;
    })
    .join('');
  return `<table class="fx-assets"><thead><tr><th>File</th><th>Size</th><th>SHA-256</th></tr></thead><tbody>${rows}</tbody></table>`;
}

/** One release: heading, date, notes and its files with their SHA-256 hashes. */
export function renderRelease(r: Release): string {
  const badge = r.prerelease ? ' <span class="fx-badge">pre-release</span>' : '';
  return `<section class="fx-release" id="${esc(r.tag)}">
<h3><a href="${esc(r.url)}">${esc(r.name)}</a>${badge}</h3>
<p class="fx-muted">Released ${esc(formatDate(r.publishedAt))}</p>
${r.bodyHtml ? `<div class="fx-notes">${r.bodyHtml}</div>` : ''}
${assetTable(r)}
</section>`;
}

export function renderReleaseList(data: GithubData | null): string {
  if (!data) {
    return `<p>The release list could not be loaded. See <a href="${REPO_URL}/releases">GitHub releases</a>.</p>`;
  }
  if (data.releases.length === 0) {
    return '<p>No FableExt release yet. The first one comes out when Fable does.</p>';
  }
  return data.releases.map(renderRelease).join('\n');
}

/** The "download now" box at the top of the releases page. */
export function renderDownload(data: GithubData | null): string {
  const latest = data?.releases.find((r) => !r.prerelease) ?? data?.releases[0];
  const nexus = NEXUS_URL
    ? `<a class="fx-button" href="${esc(NEXUS_URL)}">Download from Nexus Mods</a>`
    : '';
  if (!data) {
    return `<p>Release information could not be loaded right now. See <a href="${REPO_URL}/releases">GitHub releases</a>. ${nexus}</p>`;
  }
  if (!latest) {
    return `<p><strong>FableExt is not released yet.</strong> It comes out when Fable does, on Nexus Mods and on <a href="${REPO_URL}/releases">GitHub releases</a>. ${nexus}</p>`;
  }
  const zip = runtimeAsset(latest);
  const direct = zip
    ? `<a class="${nexus ? '' : 'fx-button'}" href="${esc(zip.url)}">Download ${esc(latest.tag)} for Windows (${formatSize(zip.size)})</a>`
    : `<a href="${esc(latest.url)}">Get ${esc(latest.tag)} from GitHub</a>`;
  const hash = zip?.sha256 ? `<p class="fx-muted">SHA-256 <code class="fx-hash">${esc(zip.sha256)}</code></p>` : '';
  const table = data?.idTables[0];
  const tableZip = table?.assets.find((a) => /^fablex-ids-.*\.zip$/.test(a.name));
  const ids = tableZip
    ? `<p>The download includes the ID table. Newest ID table on its own (optional, for after a game update): <a href="${esc(tableZip.url)}">${esc(tableZip.name)}</a> from ${esc(table!.name)}${
        tableZip.sha256 ? `<br><span class="fx-muted">SHA-256 <code class="fx-hash">${esc(tableZip.sha256)}</code></span>` : ''
      }</p>`
    : '<p>The download includes the ID table; no separate ID table update has been published yet.</p>';
  const badge = latest.prerelease ? ' <span class="fx-badge">pre-release</span>' : '';
  const heading = latest.prerelease
    ? `<strong>Latest pre-release: ${esc(latest.name)}</strong>${badge}`
    : `<strong>Latest: ${esc(latest.name)}</strong>`;
  const prereleaseNote = latest.prerelease
    ? '<p class="fx-muted">Pre-release build for testing and mod authors — not a final game-ready release yet.</p>'
    : '';
  return `<p>${heading}, released ${esc(formatDate(latest.publishedAt))}.</p>
${prereleaseNote}<p class="fx-actions">${nexus} ${direct}</p>${hash}${ids}`;
}

/** Patch-day and ID table part of the status page. */
export function renderLiveStatus(data: GithubData | null): string {
  if (!data) {
    return `<p class="fx-muted">Live status could not be loaded. Open <a href="${REPO_URL}/pulls">pull requests</a> show any game update in progress.</p>`;
  }
  const parts: string[] = [];
  if (data.patchDay === null) {
    parts.push(`<p class="fx-muted">Could not check for a game update in progress. Open <a href="${REPO_URL}/pulls">pull requests</a> named "Address library: Steam build …" show one.</p>`);
  } else if (data.patchDay.length > 0) {
    const items = data.patchDay
      .map(
        (p) =>
          `<li>Steam build <strong>${esc(p.steamBuild)}</strong>: ${
            p.draft ? 'some game functions still need checking' : 'new ID table ready, waiting to be published'
          } (<a href="${esc(p.url)}">#${p.number}</a>)</li>`,
      )
      .join('');
    parts.push(`<aside class="starlight-aside starlight-aside--caution"><p class="starlight-aside__title">Game update in progress</p><div class="starlight-aside__content"><p>A new Fable version is out and FableExt's ID table for it is being made:</p><ul>${items}</ul><p>Until it is published, most mods keep working and FableExt switches off only the ones it cannot support yet. See <a href="/getting-started/game-updates/">When Fable updates</a>.</p></div></aside>`);
  } else {
    parts.push('<p>No game update is in progress.</p>');
  }
  const table = data.idTables[0];
  parts.push(
    table
      ? `<p>Latest ID table: <a href="${esc(table.url)}">${esc(table.name)}</a>, published ${esc(formatDate(table.publishedAt))}.</p>`
      : '<p>No ID table has been published yet.</p>',
  );
  const rel = data.releases.find((r) => !r.prerelease) ?? data.releases[0];
  const relBadge = rel?.prerelease ? ' <span class="fx-badge">pre-release</span>' : '';
  parts.push(
    rel
      ? `<p>Latest FableExt: <a href="/releases/#${esc(rel.tag)}">${esc(rel.name)}</a>${relBadge}, released ${esc(formatDate(rel.publishedAt))}.</p>`
      : '<p>FableExt has no release yet.</p>',
  );
  return parts.join('\n');
}

let buildData: Promise<GithubData | null> | undefined;
/** One build-time fetch shared by every page that needs it. */
export function githubDataForBuild(): Promise<GithubData | null> {
  buildData ??= fetchGithubDataAtBuild();
  return buildData;
}

export type LiveView = 'download' | 'releases' | 'status';

export function renderView(view: LiveView, data: GithubData | null): string {
  if (view === 'download') return renderDownload(data);
  if (view === 'releases') return renderReleaseList(data);
  return renderLiveStatus(data);
}
