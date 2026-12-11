// Supported game builds, read from the ID table in the repository (data/addrlib/fablex-ids.json)
// when the docs are built. Used by <SupportedBuilds /> and by the llms.txt pages.
import table from '../../../data/addrlib/fablex-ids.json';

export interface SupportedBuild {
  exeVersion: string;
  steamBuildId?: number;
  sha256: string;
}

interface BuildEntry {
  exe_version?: string;
  steam_build_id?: number;
}

export const tableVersion: number = table.table_version;

export function supportedBuilds(): SupportedBuild[] {
  const builds = (table.builds ?? {}) as Record<string, BuildEntry>;
  return Object.entries(builds)
    .map(([sha256, b]) => ({
      exeVersion: b.exe_version ?? '',
      steamBuildId: b.steam_build_id,
      sha256,
    }))
    .sort((a, b) => (b.steamBuildId ?? 0) - (a.steamBuildId ?? 0));
}

/** The same list as Markdown, for llms.txt. */
export function supportedBuildsMarkdown(): string {
  const builds = supportedBuilds();
  if (builds.length === 0) {
    return `ID table v${tableVersion} lists no game builds yet: Fable is not out, or its first table is still being made.`;
  }
  const rows = builds.map(
    (b) => `| ${b.exeVersion || 'unknown'} | ${b.steamBuildId ?? 'unknown'} | \`${b.sha256.slice(0, 12)}\` |`,
  );
  return [
    `ID table v${tableVersion} supports these game builds (newest first):`,
    '',
    '| Game version | Steam build | EXE hash |',
    '| :--- | :--- | :--- |',
    ...rows,
  ].join('\n');
}
