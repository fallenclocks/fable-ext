import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

test('the homepage arch loads without imports and builds its shapes and scene', async () => {
  const module = await WebAssembly.compile(await readFile(new URL('../src/components/arch/arch.wasm', import.meta.url)));
  assert.deepEqual(WebAssembly.Module.imports(module), []);
  const { exports: lib } = await WebAssembly.instantiate(module, {});
  lib.__wasm_call_ctors?.();
  // Memory can move when it grows, so look at a list only after everything is allocated.
  const list = (n) => [lib.blood_alloc(n * 4, 16) >>> 0, n];
  const see = ([at, n], Type = Float32Array) => new Type(lib.memory.buffer, at, n);

  const corners = list(700000), ends = list(300000), parts = list(16);
  const used = lib.arch_shapes(...corners, ...ends, ...parts, 1);
  const part = see(parts, Uint32Array);
  assert.ok(used > 1000 && used * 12 <= corners[1]);
  assert.ok(part[14] + part[15] <= ends[1]);
  assert.ok(see(corners).subarray(0, used * 12).every(Number.isFinite));
  assert.ok(see(ends, Uint32Array).subarray(0, part[14] + part[15]).every((i) => i < used));

  const scene = list(2048), sparks = list(lib.arch_sparks(500));
  see(scene).fill(0);
  lib.arch_begin(...scene, ...sparks);
  // The inputs gpu.js sets: how far the page is scrolled, seconds since the last frame, and the size of the picture.
  const at = 620;
  for (let i = 0; i <= 60; i++) {
    see(scene).set([i / 60, 1 / 60, 1200, 700], at);
    lib.arch_frame(...scene, ...sparks);
  }
  assert.ok(see(scene).every(Number.isFinite));
  assert.ok(see(sparks).every(Number.isFinite));
});
