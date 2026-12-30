// Tests for src/lib/api-index.mjs, the data behind the API list page.
// Run: npm --prefix docs test
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { apiIndexMarkdown, buildApiIndex, firstSentence, headerFunctions, loadApiIndex } from '../src/lib/api-index.mjs';

const docsRoot = fileURLToPath(new URL('..', import.meta.url));
const sdk = (name) => readFileSync(new URL(`../../sdk-types/${name}`, import.meta.url), 'utf8');
const groups = loadApiIndex(docsRoot);
const entries = groups.flatMap((g) => g.entries);

test('lists every Lua function, callback and native call once', () => {
  const api = JSON.parse(sdk('fablex_api.json'));
  const lua = [...api.functions, ...api.classes.flatMap((c) => c.methods ?? [])].map((f) => f.path);
  const expected = [...lua, ...api.callbacks.map((c) => c.name)].sort();
  assert.deepEqual(entries.filter((e) => e.lang === 'lua').map((e) => e.name).sort(), expected);
  const native = entries.filter((e) => e.lang === 'native').map((e) => e.name);
  for (const name of ['log', 'lease_acquire', 'input_capture', 'on_tick']) assert.ok(native.includes(name), name);
  assert.equal(new Set(entries.map((e) => e.id)).size, entries.length, 'row IDs are unique');
});

test('descriptions are one clean line', () => {
  for (const e of entries) {
    assert.ok(e.description && !e.description.includes('\n'), e.name);
    assert.doesNotMatch(e.paragraphs.join(' '), /FablexStatus::|`#\d+`|\((?:ABI|appended in) 0\./, e.name);
  }
  assert.equal(firstSentence('Reads it (e.g. `a.b`) now. Then more.'), 'Reads it (e.g. `a.b`) now.');
  assert.equal(firstSentence('Only one sentence'), 'Only one sentence');
});

test('keeps the status of features that Fable does not have yet', () => {
  const status = (name) => entries.find((e) => e.name === name).status;
  assert.equal(status('fablex.log.info'), 'stable');
  assert.equal(status('fablex.player.set_health'), 'preview');
  assert.equal(status('morph_set'), 'experimental');
  assert.equal(status('query_domain'), 'parked');
});

test('reads function pointers out of a header', () => {
  const header = `typedef struct T {
  /**
   * Size.
   */
  uint32_t struct_size;
  /**
   * Does it (ABI 0.2). See [\`Other\`].
   *
   * \`FablexStatus::ErrNotFound\`: gone.
   */
  FablexStatus (*do_it)(void *ctx,
                        struct FablexStr id);
} T;`;
  assert.deepEqual(headerFunctions(header, 'T'), [
    {
      name: 'do_it',
      signature: 'FablexStatus do_it(\n  void *ctx,\n  FablexStr id\n)',
      paragraphs: ['Does it. See `Other`.', '`ErrNotFound`: gone.'],
    },
  ]);
});

test('shows the version of a later function and refuses unknown names', () => {
  const api = {
    functions: [{ path: 'fablex.x.a', description: 'Does a.', stability: 'stable', params: [], returns: [] }],
    callbacks: [],
    classes: [],
  };
  const luaPages = {
    index: '| [fablex.x](/reference/lua/x/) | Stable | 1 |',
    x: 'title: "fablex.x"\n\n## `fablex.x.a`\n',
  };
  const build = (added) => buildApiIndex({ api, header: sdk('fablex_sdk.h'), luaPages, added });
  assert.match(apiIndexMarkdown(build({ 'fablex.x.a': '0.2.0' })), /added in 0\.2\.0\): Does a\./);
  assert.throws(() => build({ 'fablex.x.gone': '0.2.0' }), /fablex\.x\.gone/);
});
