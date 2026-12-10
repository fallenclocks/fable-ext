import { copyFileSync, existsSync, mkdirSync, readdirSync, rmSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);

const docsRoot = resolve(__dirname, '..');
const repoRoot = resolve(docsRoot, '..');
const sourceSchemasDir = join(repoRoot, 'schemas');
const publicSchemasDir = join(docsRoot, 'public', 'schemas');

if (!existsSync(sourceSchemasDir)) {
  console.error(`Source schemas directory not found: ${sourceSchemasDir}`);
  process.exit(1);
}

mkdirSync(publicSchemasDir, { recursive: true });

for (const existing of readdirSync(publicSchemasDir)) {
  if (existing.endsWith('.schema.json')) {
    rmSync(join(publicSchemasDir, existing));
  }
}

const schemaFiles = readdirSync(sourceSchemasDir)
  .filter((name) => name.endsWith('.schema.json'))
  .sort();

if (schemaFiles.length === 0) {
  console.error(`No *.schema.json files found in ${sourceSchemasDir}`);
  process.exit(1);
}

for (const file of schemaFiles) {
  const src = join(sourceSchemasDir, file);
  const dst = join(publicSchemasDir, file);
  copyFileSync(src, dst);
}

console.log(`Synced ${schemaFiles.length} JSON schemas into ${publicSchemasDir}`);

// The Lua API reference for tools and coding assistants: /api/fablex_api.json and .lua.
const publicApiDir = join(docsRoot, 'public', 'api');
mkdirSync(publicApiDir, { recursive: true });
for (const file of ['fablex_api.json', 'fablex_api.lua']) {
  const src = join(repoRoot, 'sdk-types', file);
  if (!existsSync(src)) {
    console.error(`Missing ${src}; run \`fablex codegen\` from the repo root`);
    process.exit(1);
  }
  copyFileSync(src, join(publicApiDir, file));
}
console.log(`Synced the Lua API reference into ${publicApiDir}`);
