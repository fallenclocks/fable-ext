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
 * @property {string} source  'log', 'crash' or 'empty'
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
  let crashInfo = null;
  if (attr && typeof attr === 'object') {
    crashInfo = {
      mod_id: String(attr.mod_id ?? ''),
      callback_site: String(attr.callback_site ?? ''),
      exception_code: String(attr.exception_code ?? ''),
      error_code: String(attr.error_code ?? ''),
    };
    const code = crashInfo.error_code;
    if (code && !problems.has(code)) {
      problems.set(code, {
        code,
        level: 'error',
        count: 1,
        mods: crashInfo.mod_id ? [crashInfo.mod_id] : [],
        message: `Crash in ${crashInfo.callback_site || 'a mod callback'} (${crashInfo.exception_code})`,
        help: byCode.get(code) ?? null,
      });
    }
  }

  const stage = has('FX-I004')
    ? 'The game world loaded with mods running.'
    : has('FX-I003')
      ? 'Mods loaded, but the game world had not finished loading yet.'
      : has('FX-I001')
        ? 'FableExt started, but mods never finished loading.'
        : records.length
          ? 'The start of the game session is not in this file, so this may be only part of the log.'
          : 'No FableExt log lines found.';

  const sorted = [...problems.values()].sort((a, b) => {
    if (a.level !== b.level) return a.level === 'error' ? -1 : 1;
    return (order.get(a.code) ?? 1e9) - (order.get(b.code) ?? 1e9) || a.code.localeCompare(b.code);
  });

  return {
    source: attr ? 'crash' : records.length ? 'log' : 'empty',
    fablexVersion: boot?.fablex_version ?? env?.fablex_version ?? null,
    gameBuild,
    stage,
    blockedBy: BLOCKING.find((c) => problems.has(c)) ?? null,
    disabledMods: [...disabled.values()],
    problems: sorted,
    crash: crashInfo,
    sessions: starts,
    lines: session.length,
  };
}

// ---------------------------------------------------------------------------------------
// Zip reading (crash reports). Only what our own crash zips use: stored or deflated
// entries, found through the central directory.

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

/**
 * Summarizes a file the player picked: a crash report zip, or log text.
 * @param {Uint8Array} bytes
 * @param {Array<any>} catalog
 * @returns {Promise<Summary>}
 */
export async function summarizeFile(bytes, catalog) {
  if (bytes.length >= 4 && bytes[0] === 0x50 && bytes[1] === 0x4b) {
    const zip = readZip(bytes);
    const logs = (await zip.text('recent_logs.jsonl')) ?? '';
    return summarizeRecords(parseLines(logs), catalog, {
      attribution: tryJson(await zip.text('attribution.json')),
      environment: tryJson(await zip.text('environment.json')),
    });
  }
  return summarizeText(new TextDecoder().decode(bytes), catalog);
}

/**
 * Summarizes pasted log text.
 * @param {string} text
 * @param {Array<any>} catalog
 */
export function summarizeText(text, catalog) {
  return summarizeRecords(parseLines(text), catalog);
}
