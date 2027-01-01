// Reads a FableExt log (`_runtime/logs/fablex.jsonl`) or a crash report zip
// (`_runtime/crash_reports/crash_report_*.zip`) and turns it into a plain summary.
//
// Runs in the browser on the "Read a log" docs page and in `node --test` (docs/tests).
// Nothing here touches the network: the page reads the file the player picks and
// calls `summarize`.

/** Codes that mean FableExt stayed off for the whole session. */
const BLOCKING = ['FX-E501', 'FX-E502', 'FX-E503', 'FX-E504', 'FX-W001'];

/** Codes that are noise for a player (overlay turned off on purpose, recon notes). */
const QUIET = new Set(['FX-E310', 'FX-W503']);

/**
 * Parses JSONL text into log records. Lines that are not JSON objects are kept as
 * `{ code, level: 'unknown', message }` when they mention an FX code, so a log
 * pasted from a console or a forum post still gives something.
 * @param {string} text
 * @returns {Array<Record<string, any>>}
 */
export function parseLines(text) {
  const out = [];
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line) continue;
    if (line.startsWith('{')) {
      try {
        const v = JSON.parse(line);
        if (v && typeof v === 'object' && !Array.isArray(v)) {
          out.push(v);
          continue;
        }
      } catch {
        // fall through to the text match
      }
    }
    const m = line.match(/\bFX-[EWI]\d{3}\b/);
    if (m) {
      const lvl = /\berror\b/i.test(line)
        ? 'error'
        : /\bwarn/i.test(line)
          ? 'warn'
          : m[0][3] === 'E'
            ? 'error'
            : m[0][3] === 'W'
              ? 'warn'
              : 'info';
      out.push({ code: m[0], level: lvl, message: line.slice(0, 300) });
    }
  }
  return out;
}

function levelOf(rec) {
  return String(rec.level ?? '').toLowerCase();
}

function modsOf(rec) {
  const mods = [];
  if (Array.isArray(rec.mods)) mods.push(...rec.mods.map(String));
  if (typeof rec.mod_id === 'string' && rec.mod_id) mods.push(rec.mod_id);
  return mods;
}

/**
 * @typedef {object} Problem
 * @property {string} code
 * @property {string} level  'error' or 'warn'
 * @property {number} count
 * @property {string[]} mods
 * @property {string} message  first message seen for this code
 * @property {any} help  catalog entry, or null for a code the catalog does not know
 */

/**
 * @typedef {object} Summary
 * @property {string} source  'log', 'crash', 'bundle', 'proxy' (proxy_boot.txt) or 'empty'
 * @property {string|null} fablexVersion
 * @property {{exe_version?: string, steam_build_id?: any, steam_app_id?: any, exe?: string}|null} gameBuild
 * @property {string} stage  plain words for how far the session got
 * @property {string|null} blockedBy  code that kept FableExt off, if any
 * @property {Array<{mod_id: string, why: string, codes: string[]}>} disabledMods
 * @property {Problem[]} problems  errors first, then warnings, each in catalog order
 * @property {{mod_id: string, callback_site: string, exception_code: string, error_code: string}|null} crash
 * @property {number} sessions  game starts found in the text
 * @property {number} lines  records read from the last session
 */

/**
 * Summarizes records from one log or crash report.
 * @param {Array<Record<string, any>>} records
 * @param {Array<any>} catalog  output of `fablex explain --all --json`
 * @param {{attribution?: any, environment?: any, modGraph?: any[]}} [crash]
 * @returns {Summary}
 */
export function summarizeRecords(records, catalog, crash = {}) {
  const byCode = new Map(catalog.map((h) => [h.code, h]));
  const order = new Map(catalog.map((h, i) => [h.code, i]));
  const starts = records.reduce((n, r) => n + (r.code === 'FX-I001' ? 1 : 0), 0);
  let from = -1;
  for (let i = records.length - 1; i >= 0; i--) {
    if (records[i].code === 'FX-I001') {
      from = i;
      break;
    }
  }
  const session = records.slice(Math.max(from, 0));
  const has = (code) => session.some((r) => r.code === code);
  const first = (code) => session.find((r) => r.code === code);

  const boot = first('FX-I001');
  const ident = first('FX-I002') ?? first('FX-W002');
  const env = crash.environment ?? null;
  let gameBuild = null;
  if (ident) {
    gameBuild = {
      exe_version: ident.exe_version,
      steam_build_id: ident.steam_build_id,
      steam_app_id: ident.steam_app_id,
      exe: boot?.exe,
    };
  } else if (env && env.game_build && typeof env.game_build === 'object') {
    gameBuild = { ...env.game_build };
  }

  /** @type {Map<string, Problem>} */
  const problems = new Map();
  /** @type {Map<string, {mod_id: string, why: string, codes: string[]}>} */
  const disabled = new Map();
  for (const r of session) {
    const code = typeof r.code === 'string' ? r.code : '';
    const level = levelOf(r);
    if (code === 'FX-E407' || r.disabled === true || r.quarantined === true) {
      for (const m of modsOf(r)) {
        if (!disabled.has(m)) {
          disabled.set(m, {
            mod_id: m,
            why: String(r.message ?? ''),
            codes: Array.isArray(r.cause_codes) ? r.cause_codes.map(String) : code ? [code] : [],
          });
        }
      }
    }
    const isProblem = level === 'error' || level.startsWith('warn');
    if (!code || !isProblem || QUIET.has(code)) continue;
    let p = problems.get(code);
    if (!p) {
      p = {
        code,
        level: level === 'error' ? 'error' : 'warn',
        count: 0,
        mods: [],
        message: String(r.message ?? r.what ?? ''),
        help: byCode.get(code) ?? null,
      };
      problems.set(code, p);
    }
    p.count += 1;
    if (level === 'error') p.level = 'error';
    for (const m of modsOf(r)) if (!p.mods.includes(m)) p.mods.push(m);
  }

  const attr = crash.attribution ?? null;
  const causal = crash.causal ?? null;
  const doctor = crash.doctor ?? null;
  const lastBoot = crash.lastBoot ?? null;
  let crashInfo = null;
  if (attr && typeof attr === 'object') {
    const rawMod = String(attr.mod_id ?? attr.owner ?? '');
    const rawSite = String(attr.callback_site ?? attr.site ?? '');
    const rawExc = String(attr.exception_code ?? attr.exception ?? '');
    let rawCode = String(attr.error_code ?? '');
    if (!rawCode && typeof attr.status === 'string') {
      const m = attr.status.match(/\bFX-[EWI]\d{3}\b/);
      rawCode = m ? m[0] : (rawMod ? 'FX-E405' : '');
    }
    crashInfo = {
      mod_id: rawMod,
      callback_site: rawSite,
      exception_code: rawExc,
      error_code: rawCode,
    };
    const code = crashInfo.error_code;
    if (code && !problems.has(code)) {
      problems.set(code, {
        code,
        level: 'error',
        count: 1,
        mods: crashInfo.mod_id ? [crashInfo.mod_id] : [],
        message: `Crash in ${crashInfo.callback_site || 'a mod callback'}${crashInfo.exception_code ? ` (${crashInfo.exception_code})` : ''}`,
        help: byCode.get(code) ?? null,
      });
    }
  }

  /** @type {Array<{mod_id: string, score: number, reasons: string[]}>} */
  const causalSuspects = [];
  if (causal && Array.isArray(causal.suspects)) {
    for (const s of causal.suspects) {
      if (s && typeof s.mod_id === 'string') {
        causalSuspects.push({
          mod_id: s.mod_id,
          score: typeof s.score === 'number' ? s.score : 0,
          reasons: Array.isArray(s.reasons) ? s.reasons.map(String) : [],
        });
      }
    }
  }

  /** @type {Array<{id: string, status: string, title: string, fix: string[]}>} */
  const doctorChecks = [];
  if (doctor && Array.isArray(doctor.checks)) {
    for (const c of doctor.checks) {
      if (!c || typeof c !== 'object') continue;
      const st = String(c.status ?? '').toLowerCase();
      if (st === 'fail' || st === 'warn') {
        doctorChecks.push({
          id: String(c.id ?? ''),
          status: st,
          title: String(c.title ?? ''),
          fix: Array.isArray(c.fix) ? c.fix.map(String) : [],
        });
      }
    }
  }

  const stage = has('FX-I004')
    ? 'The game world loaded with mods running.'
    : has('FX-I003')
      ? 'Mods loaded, but the game world had not finished loading yet.'
      : has('FX-I001')
        ? 'FableExt started, but mods never finished loading.'
        : lastBoot && typeof lastBoot.stage === 'string'
          ? `Last recorded boot stage: ${lastBoot.stage}.`
          : records.length
            ? 'The start of the game session is not in this file, so this may be only part of the log.'
            : doctor
              ? 'Read a FableExt doctor support bundle.'
              : 'No FableExt log lines found.';

  const sorted = [...problems.values()].sort((a, b) => {
    if (a.level !== b.level) return a.level === 'error' ? -1 : 1;
    return (order.get(a.code) ?? 1e9) - (order.get(b.code) ?? 1e9) || a.code.localeCompare(b.code);
  });

  const hasContent = Boolean(attr || causal || doctor || lastBoot || crash.summaryText || records.length);
  const source = doctor
    ? 'bundle'
    : attr || causal
      ? 'crash'
      : hasContent
        ? 'log'
        : 'empty';

  return {
    source,
    fablexVersion: boot?.fablex_version ?? env?.fablex_version ?? lastBoot?.fablex_version ?? doctor?.fablex_version ?? null,
    gameBuild,
    stage,
    blockedBy: BLOCKING.find((c) => problems.has(c)) ?? null,
    disabledMods: [...disabled.values()],
    problems: sorted,
    crash: crashInfo,
    causalSuspects,
    doctorChecks,
    summaryText: typeof crash.summaryText === 'string' ? crash.summaryText : null,
    proxyBoot: typeof crash.proxyBoot === 'string' ? crash.proxyBoot : null,
    hasCrashDump: Boolean(crash.hasCrashDump),
    sessions: starts,
    lines: session.length,
  };
}

// ---------------------------------------------------------------------------------------
// Zip reading (crash reports & doctor support bundles). Only what our own zips use:
// stored or deflated entries, found through the central directory.

/**
 * Lists the entries of a zip file and returns a function that inflates one by name.
 * @param {Uint8Array} bytes
 */
export function readZip(bytes) {
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let eocd = -1;
  for (let i = bytes.length - 22; i >= Math.max(0, bytes.length - 22 - 65535); i--) {
    if (dv.getUint32(i, true) === 0x06054b50) {
      eocd = i;
      break;
    }
  }
  if (eocd < 0) throw new Error('not a zip file');
  const count = dv.getUint16(eocd + 10, true);
  let p = dv.getUint32(eocd + 16, true);
  const entries = new Map();
  const dec = new TextDecoder();
  for (let n = 0; n < count; n++) {
    if (dv.getUint32(p, true) !== 0x02014b50) throw new Error('broken zip directory');
    const method = dv.getUint16(p + 10, true);
    const csize = dv.getUint32(p + 20, true);
    const nameLen = dv.getUint16(p + 28, true);
    const extraLen = dv.getUint16(p + 30, true);
    const commentLen = dv.getUint16(p + 32, true);
    const local = dv.getUint32(p + 42, true);
    const name = dec.decode(bytes.subarray(p + 46, p + 46 + nameLen));
    entries.set(name, { method, csize, local });
    p += 46 + nameLen + extraLen + commentLen;
  }
  return {
    names: [...entries.keys()],
    /** @param {string} name @returns {Promise<string|null>} */
    async text(name) {
      const e = entries.get(name);
      if (!e) return null;
      const lnameLen = dv.getUint16(e.local + 26, true);
      const lextraLen = dv.getUint16(e.local + 28, true);
      const start = e.local + 30 + lnameLen + lextraLen;
      const data = bytes.subarray(start, start + e.csize);
      if (e.method === 0) return dec.decode(data);
      if (e.method !== 8) throw new Error(`unsupported zip compression in ${name}`);
      const stream = new Blob([data]).stream().pipeThrough(new DecompressionStream('deflate-raw'));
      return dec.decode(await new Response(stream).arrayBuffer());
    },
  };
}

function tryJson(text) {
  if (text == null) return undefined;
  try {
    return JSON.parse(text);
  } catch {
    return undefined;
  }
}

async function firstText(zip, candidates) {
  for (const name of candidates) {
    const found = await zip.text(name);
    if (found != null) return found;
  }
  return null;
}

/**
 * Summarizes a file the player picked: a crash report zip, a doctor support bundle zip, or log text.
 * @param {Uint8Array} bytes
 * @param {Array<any>} catalog
 * @returns {Promise<Summary>}
 */
export async function summarizeFile(bytes, catalog) {
  if (bytes.length >= 4 && bytes[0] === 0x50 && bytes[1] === 0x4b) {
    const zip = readZip(bytes);
    const logs =
      (await firstText(zip, [
        'recent_logs.jsonl',
        'fablex.jsonl',
        'latest_crash/recent_logs.jsonl',
      ])) ?? '';
    const attribution = tryJson(
      await firstText(zip, ['attribution.json', 'latest_crash/attribution.json']),
    );
    const environment = tryJson(
      await firstText(zip, ['environment.json', 'latest_crash/environment.json']),
    );
    const causal = tryJson(await firstText(zip, ['causal.json', 'latest_crash/causal.json']));
    const doctor = tryJson(await zip.text('doctor.json'));
    const lastBoot = tryJson(
      await firstText(zip, ['last_boot.json', 'latest_crash/last_boot.json']),
    );
    const summaryText = await firstText(zip, ['SUMMARY.txt', 'latest_crash/SUMMARY.txt']);
    const proxyBoot = await firstText(zip, ['proxy_boot.txt', 'latest_crash/proxy_boot.txt']);
    const hasCrashDump = zip.names.some((n) => n.toLowerCase().endsWith('.dmp'));
    return summarizeRecords(parseLines(logs), catalog, {
      attribution,
      environment,
      causal,
      doctor,
      lastBoot,
      summaryText,
      proxyBoot,
      hasCrashDump,
    });
  }
  return summarizeText(new TextDecoder().decode(bytes), catalog);
}

/**
 * Formats a concise plain-text summary suitable for Discord, Nexus, or GitHub bug reports.
 * Never includes private stack memory or raw dump bytes.
 * @param {Summary} s
 * @returns {string}
 */
export function formatPlainSummary(s) {
  const lines = [];
  lines.push(`FableExt: ${s.fablexVersion ?? 'unknown'}`);
  if (s.gameBuild) {
    const parts = [
      s.gameBuild.exe_version && `v${s.gameBuild.exe_version}`,
      s.gameBuild.steam_build_id != null && `Steam build ${s.gameBuild.steam_build_id}`,
    ].filter(Boolean);
    if (parts.length) lines.push(`Game build: ${parts.join(', ')}`);
  }
  lines.push(`Stage: ${s.stage}`);
  if (s.blockedBy) lines.push(`Blocked by: ${s.blockedBy}`);
  if (s.crash) {
    lines.push(
      `Crash: ${s.crash.mod_id || 'unknown'} (${s.crash.callback_site || 'unknown site'}${s.crash.exception_code ? `, ${s.crash.exception_code}` : ''})`,
    );
  }
  if (s.causalSuspects?.length) {
    lines.push(
      `Causal suspects: ${s.causalSuspects.slice(0, 5).map((x) => `${x.mod_id} (score ${x.score})`).join(', ')}`,
    );
  }
  if (s.disabledMods?.length) {
    lines.push(`Disabled mods: ${s.disabledMods.map((m) => m.mod_id).join(', ')}`);
  }
  if (s.problems?.length) {
    lines.push('Problems:');
    for (const p of s.problems) {
      const mods = p.mods.length ? ` [${p.mods.join(', ')}]` : '';
      lines.push(`- ${p.code} (${p.level}, x${p.count})${mods}: ${p.help?.title ?? p.message}`);
    }
  }
  if (s.doctorChecks?.length) {
    lines.push('Doctor findings:');
    for (const c of s.doctorChecks) {
      lines.push(`- [${c.status.toUpperCase()}] ${c.id}: ${c.title}`);
    }
  }
  return lines.join('\n');
}

/** What `version.dll` could not do, by Windows error number. Same causes as `fablex doctor`. */
function explainLoadError(err) {
  switch (err) {
    case 2:
    case 3:
    case 126:
      return 'FableExtMods/_bin/fablex_core.dll, or a file it needs, is missing. Your antivirus may have removed it. Extract the FableExt runtime zip into the game folder again.';
    case 5:
    case 225:
      return 'Windows or your antivirus blocked FableExtMods/_bin/fablex_core.dll. Look in Windows Security > Protection history, restore the file and allow it.';
    case 193:
      return 'FableExtMods/_bin/fablex_core.dll is damaged. Extract the FableExt runtime zip into the game folder again.';
    case 4551:
      return 'Windows Smart App Control blocked FableExtMods/_bin/fablex_core.dll, because FableExt is not code-signed. See "Verifying downloads" in these docs.';
    default:
      return 'Windows could not load FableExtMods/_bin/fablex_core.dll. Extract the FableExt runtime zip into the game folder again.';
  }
}

/**
 * Reads `proxy_boot.txt`, the one line `version.dll` writes at each game start. It is the only
 * file there is when FableExt itself could not be loaded.
 * @param {string} text
 * @returns {{ok: boolean, message: string}|null}  null when the text is something else
 */
export function readProxyBoot(text) {
  const m = text.match(
    /^\s*ts_unix=\d+ .*?\bload_err=(\d+) bootstrap_found=(\S+) bootstrap_rc=(\S+) core_path=/,
  );
  if (!m) return null;
  const err = Number(m[1]);
  if (err !== 0) {
    return { ok: false, message: `FableExt did not start (Windows error ${err}). ${explainLoadError(err)}` };
  }
  if (m[2] === '0' || m[2] === 'false') {
    return {
      ok: false,
      message:
        'FableExt did not start: version.dll and fablex_core.dll are from different versions. Extract the FableExt runtime zip into the game folder again.',
    };
  }
  if (m[3] === 'running') {
    return { ok: false, message: 'FableExt was starting when the game closed or crashed. Look for a newer crash_report_*.zip.' };
  }
  if (m[3] === '-2') {
    return {
      ok: true,
      message:
        "A helper program, such as the game's crash reporter, wrote this line. FableExt stays off there. fablex.jsonl in the same folder is about the game.",
    };
  }
  if (m[3] !== '0') {
    return { ok: false, message: 'FableExt was loaded but stopped while it started. fablex.jsonl in the same folder says why.' };
  }
  return { ok: true, message: 'version.dll loaded FableExt without problems. fablex.jsonl in the same folder has the rest.' };
}

/**
 * Summarizes pasted log text.
 * @param {string} text
 * @param {Array<any>} catalog
 */
export function summarizeText(text, catalog) {
  const proxy = readProxyBoot(text);
  if (proxy) {
    const summary = summarizeRecords([], catalog, { proxyBoot: text });
    return { ...summary, source: 'proxy', stage: proxy.message, proxyOk: proxy.ok };
  }
  return summarizeRecords(parseLines(text), catalog);
}
