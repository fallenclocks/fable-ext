'use strict';
const test = require('node:test');
const assert = require('node:assert');
const path = require('path');
const n = require('../lib/nexus');

const manifest = (extra) => JSON.stringify({ schema_version: 1, mod_id: 'm', name: 'm', version: '1.2.0', abi_version: '0.2', ...extra });

test('reads nexus_mod_id and version from a manifest', () => {
  assert.deepStrictEqual(n.nexusInfoFromManifestText(manifest({ nexus_mod_id: 42 })), { nexusId: 42, version: '1.2.0' });
  assert.strictEqual(n.nexusInfoFromManifestText(manifest({})), null);
  assert.strictEqual(n.nexusInfoFromManifestText(manifest({ nexus_mod_id: '42' })), null);
  assert.strictEqual(n.nexusInfoFromManifestText(manifest({ nexus_mod_id: 0 })), null);
  assert.strictEqual(n.nexusInfoFromManifestText('{broken'), null);
});

test('fills attributes only for mods without a Nexus ID', () => {
  const info = { nexusId: 42, version: '1.2.0' };
  assert.deepStrictEqual(n.nexusAttributesFor(info, {}), { source: 'nexus', modId: 42, version: '1.2.0' });
  assert.deepStrictEqual(n.nexusAttributesFor(info, { version: '1.1.0' }), { source: 'nexus', modId: 42 });
  assert.strictEqual(n.nexusAttributesFor(info, { source: 'nexus', modId: 7 }), null);
  assert.strictEqual(n.nexusAttributesFor(info, { modId: '7' }), null);
  assert.strictEqual(n.nexusAttributesFor(null, {}), null);
});

test('finds the manifest in a staging folder', () => {
  const root = path.join('staging', 'Some Mod');
  const files = {
    [path.join(root, 'FableExtMods', 'm', 'manifest.json')]: manifest({ nexus_mod_id: 9 }),
  };
  const fsLike = {
    readdirSync: (d) => {
      if (d === root) return ['FableExtMods'];
      if (d === path.join(root, 'FableExtMods')) return ['m'];
      throw new Error('no dir');
    },
    existsSync: (p) => p in files,
    readFileSync: (p) => files[p],
  };
  assert.deepStrictEqual(n.stagingNexusInfo(root, fsLike), { nexusId: 9, version: '1.2.0' });
  assert.strictEqual(n.stagingNexusInfo('nowhere', fsLike), null);
});
